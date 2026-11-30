-- One row per key tap in a android/perf/perf.sh trace (Perfetto trace_processor), times in ms from the
-- keyboard receiving the touch (ACTION_DOWN on its main thread):
--   handle_ms  main-thread time handling the touch (DOWN + UP dispatch, incl. the engine's sync work)
--   text_ms    until the test field's frame showing the changed text is presented (null: no change)
--   cand_ms    until the frame that drew the candidate bar's last new list before the next tap is
--              presented (its "SebType candidates" section; null: the key left the list as it was)
--   first_ms   the same for the key's first new list (中 can redraw its list after a pause, #478)
--   settle_ms  until the keyboard's last frame before the next tap is presented (incl. the key
--              preview's animation), or in 中 before a correction's redraw (#687)
--   fix_ms     in 中, a key whose list a correction redrew once typing paused (#478): until the keyboard's
--              last frame before the next tap is presented (null: no correction redrew it)
--   space      what a space or Enter found (its "SebType space" section): the model's ranking "ready" or
--              "waited" for, or the decoder's rule because the ranking was "late", "skipped" or "none";
--              in 中, a key that picks while the list is kept: the model's list "ready", "waited" for, "late"
--              or "skipped" (#639)
--   space_ms   how long that space waited for the ranking or list
-- The model's rankings and next words, one row per job, are in jobs.sql.
--   app_jank   the field's or the keyboard's frames in the window that missed their deadline
--              because of the app itself (SurfaceFlinger-side misses are left out)
with
-- A process forked during the trace can keep zygote64's name; its main thread has the app's name
-- (the last 15 characters).
ime as (select p.upid, p.pid from process p left join thread t on t.upid = p.upid and t.tid = p.pid
  where p.name = 'dev.sebb.sebtype' or t.name = 'ev.sebb.sebtype'),
field as (select p.upid from process p left join thread t on t.upid = p.upid and t.tid = p.pid
  where p.name = 'dev.sebb.sebtype.perffield' or t.name = 'btype.perffield'),
-- Android 14 names a touch's slice only by its event time ("deliverInputEvent src=0x1002
-- eventTimeNano=…"): there a DOWN is the event more than 50 ms after the one before, since monkey's
-- taps put their UP a few ms after the DOWN and taps 100 ms or more apart. That holds only for
-- single-finger taps (no swipe, long press or second finger); perf.sh checks the count against its taps.
ev as (
  select ts, dur, case when a14 then coalesce(event_ns - lag(event_ns) over (order by ts) > 50000000, 1)
    else name like '%ACTION_DOWN%' end as down
  from (select s.ts, s.dur, s.name, s.name like 'deliverInputEvent src=0x1002 %' as a14,
      cast(substr(s.name, instr(s.name, 'eventTimeNano=') + 14) as int) as event_ns
    from slice s join thread_track tt on s.track_id = tt.id join thread t using (utid) join ime using (upid)
    where t.tid = ime.pid and s.depth = 0
      and (s.name like 'dispatchInputEvent MotionEvent ACTION_DOWN%'
        or s.name like 'dispatchInputEvent MotionEvent ACTION_UP%'
        or s.name like 'deliverInputEvent src=0x1002 %'))
),
tap as (
  -- until the next tap, at most 1 s: the last tap of a run must not take in the next field's start
  select ts, min(coalesce(lead(ts) over (order by ts), ts + 1000000000), ts + 1000000000) as next_ts
  from ev where down
),
-- A correction that won (中, #478): its redraw comes after this section starts, the key's own work before. The
-- correction's own "SebType zh fix" section can't tell: one that a key made stale still runs after that key.
fixed as (
  select s.ts from slice s join thread_track tt on s.track_id = tt.id join thread t using (utid)
  where t.upid in (select upid from ime) and s.name = 'SebType zh fixed'
),
taps as (
  select ts, next_ts,
    (select min(x.ts) from fixed x where x.ts >= tap.ts and x.ts < tap.next_ts) as fixed_ts
  from tap
),
len as (
  select c.ts from counter c join process_counter_track pct on c.track_id = pct.id
  where pct.name = 'sebperf_len' and pct.upid in (select upid from field)
),
-- Each draw with its frame's token, the vsync id of the Choreographer#doFrame it ran in, and the next draw's.
drawn as (
  select s.ts, (select cast(substr(a.name, 23) as int) from ancestor_slice(s.id) a
      where a.name like 'Choreographer#doFrame %') as token
  from slice s join thread_track tt on s.track_id = tt.id join thread t using (utid)
  where t.upid in (select upid from ime) and s.name = 'SebType candidates'
),
cand as (select ts, token, lead(token) over (order by ts) as next_token from drawn),
sections as (
  select s.ts, s.dur, s.name, (select c.name from slice c where c.parent_id = s.id) as outcome
  from slice s join thread_track tt on s.track_id = tt.id join thread t using (utid)
  where t.upid in (select upid from ime) and s.name = 'SebType space'
    and s.dur >= 0  -- -1: still open when the trace ended
),
frames as (
  select a.ts, a.ts + a.dur as end_ts, a.upid in (select upid from ime) as is_ime, cast(a.name as int) as token,
    a.dur >= 0 and coalesce(a.present_type, '') <> 'Dropped Frame' as presented,
    a.jank_type like '%App Deadline Missed%' as app_late
  from actual_frame_timeline_slice a
  where a.upid in (select upid from ime) or a.upid in (select upid from field)
),
-- A list is on screen when its draw's frame is presented, or the next presented one before the next draw
-- when that frame never was (still open, dur -1, or dropped); the first frame presented after the draw can
-- be an earlier one still in flight (#624). A list replaced before any of its frames showed has no time.
shown as (
  select c.ts, (select min(f.end_ts) from frames f where f.is_ime and f.presented and f.token >= c.token
      and (c.next_token is null or f.token < c.next_token)) as end_ts
  from cand c
)
select
  taps.ts,
  round((select sum(dur) from ev where ev.ts >= taps.ts and ev.ts < taps.next_ts) / 1e6, 2) as handle_ms,
  round(((select min(f.end_ts) from frames f where not f.is_ime and f.ts >= (
      select min(len.ts) from len where len.ts >= taps.ts and len.ts < taps.next_ts))
    - taps.ts) / 1e6, 1) as text_ms,
  round(((select sh.end_ts from shown sh where sh.ts >= taps.ts and sh.ts < taps.next_ts order by sh.ts desc limit 1)
    - taps.ts) / 1e6, 1) as cand_ms,
  round(((select sh.end_ts from shown sh where sh.ts >= taps.ts and sh.ts < taps.next_ts order by sh.ts limit 1)
    - taps.ts) / 1e6, 1) as first_ms,
  round(((select max(f.end_ts) from frames f where f.is_ime and f.ts >= taps.ts
      and f.ts < coalesce(taps.fixed_ts, taps.next_ts))
    - taps.ts) / 1e6, 1) as settle_ms,
  (select sp.outcome from sections sp where sp.name = 'SebType space' and sp.ts >= taps.ts and sp.ts < taps.next_ts)
    as space,
  round((select sp.dur from sections sp where sp.name = 'SebType space' and sp.ts >= taps.ts and sp.ts < taps.next_ts)
    / 1e6, 1) as space_ms,
  (select count(*) from frames f where f.app_late and f.ts >= taps.ts and f.ts < taps.next_ts) as app_jank,
  (select count(*) from frames f where f.ts >= taps.ts and f.ts < taps.next_ts) as frames,
  round(((select max(f.end_ts) from frames f where f.is_ime and f.ts >= taps.fixed_ts and f.ts < taps.next_ts)
    - taps.ts) / 1e6, 1) as fix_ms
from taps order by taps.ts;
