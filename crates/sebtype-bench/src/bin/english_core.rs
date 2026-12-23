//! SebType's full English engine harness (`english-core`, #244, #789, #870): drives
//! `sebtype_english::make_english` (or `Core` in `session=1` mode) as the keyboard drives it. Apache-2.0, SebType.
//!
//!   english-core SET.tsv OUT.tsv LAYOUT DICT MODEL [session=0|1]

use std::env;
use std::path::Path;
use std::process;
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use sebtype_bench::english::{run_english_harness, EnglishStack, Item, Output};
use sebtype_bench::read_layout;
use sebtype_core::{char_sym, keysym, Core, Engine, Field, Key, Lang, Settings};
use sebtype_english::{make_english, EnglishPaths, ReadyCallback};

fn is_word_char(c: char) -> bool {
    c.is_alphabetic() || c == '\''
}

struct ReadyGate {
    count: Mutex<i32>,
    cv: Condvar,
}

impl ReadyGate {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            count: Mutex::new(0),
            cv: Condvar::new(),
        })
    }
    fn callback(self: &Arc<Self>) -> ReadyCallback {
        let gate = Arc::clone(self);
        Arc::new(move || {
            let mut g = gate.count.lock().unwrap();
            *g += 1;
            gate.cv.notify_all();
        })
    }
    fn readies(&self) -> i32 {
        *self.count.lock().unwrap()
    }
    fn wait_ready(&self, after: i32) -> Result<(), String> {
        let g = self.count.lock().unwrap();
        let (_g, res) = self
            .cv
            .wait_timeout_while(g, Duration::from_secs(120), |c| *c <= after)
            .unwrap();
        if res.timed_out() {
            Err("core stack: no READY after two minutes".to_owned())
        } else {
            Ok(())
        }
    }
}

enum CoreOrEngine {
    Direct(Box<dyn Engine>),
    Session(Box<Core>),
}

struct CoreStack {
    session: bool,
    gate: Arc<ReadyGate>,
    inner: CoreOrEngine,
}

impl CoreStack {
    fn new(layout_path: &str, dict: &str, model: &str, session: bool) -> Result<Self, String> {
        let lay = read_layout(Path::new(layout_path))
            .map_err(|e| format!("can't read {layout_path}: {e}"))?;
        let gate = ReadyGate::new();
        let ready_cb = gate.callback();

        let inner = if session {
            let cs = Settings {
                languages: vec![Lang::English],
                learning: true,
                ..Settings::default()
            };
            let dict_s = dict.to_owned();
            let model_s = model.to_owned();
            let mut core = Core::with_default_clock(
                Box::new(move |l| {
                    if l == Lang::English {
                        Some(make_english(
                            EnglishPaths {
                                dictionary: dict_s.clone(),
                                model: model_s.clone(),
                                ..Default::default()
                            },
                            Some(Arc::clone(&ready_cb)),
                        ))
                    } else {
                        None
                    }
                }),
                cs,
            );
            core.set_field(Field::Text, true);
            core.set_scope("test.app", true);
            core.set_layout(lay);
            let before = gate.readies();
            core.key(&Key::press(b'a' as u32, 0));
            core.key(&Key::press(keysym::BACK_SPACE, 0));
            gate.wait_ready(before)?;
            core.forget();
            CoreOrEngine::Session(Box::new(core))
        } else {
            let mut engine = make_english(
                EnglishPaths {
                    dictionary: dict.to_owned(),
                    model: model.to_owned(),
                    ..Default::default()
                },
                Some(ready_cb),
            );
            engine.set_layout(&lay);
            let before = gate.readies();
            engine.key(&Key::press(b'a' as u32, 0));
            engine.key(&Key::press(keysym::BACK_SPACE, 0));
            gate.wait_ready(before)?;
            CoreOrEngine::Direct(engine)
        };

        Ok(Self {
            session,
            gate,
            inner,
        })
    }
}

impl EnglishStack for CoreStack {
    fn session_mode(&self) -> bool {
        self.session
    }

    fn forget(&mut self) {
        if let CoreOrEngine::Session(ref mut c) = self.inner {
            c.forget();
        }
    }

    fn end_verify(&mut self) {
        if let CoreOrEngine::Session(ref mut c) = self.inner {
            if let Some(e) = c.engine(Lang::English) {
                e.clear();
            }
            let _ = c.take_commit();
        }
    }

    fn begin(&mut self, item: &Item) -> Result<(), String> {
        let ctx = if item.context.is_empty() {
            String::new()
        } else {
            format!("{} ", item.context)
        };
        match self.inner {
            CoreOrEngine::Session(ref mut c) => {
                if let Some(e) = c.engine(Lang::English) {
                    e.clear();
                }
                let before = self.gate.readies();
                c.set_context(&ctx, "", false);
                self.gate.wait_ready(before)
            }
            CoreOrEngine::Direct(ref mut e) => {
                let before = self.gate.readies();
                e.set_context(&ctx, "", false);
                self.gate.wait_ready(before)
            }
        }
    }

    fn run(&mut self, item: &Item) -> Result<Output, String> {
        let n = item.typed.chars().count();
        let mut out = Output::default();
        if n == 0 {
            self.begin(item)?;
            let cands = match self.inner {
                CoreOrEngine::Session(ref mut c) => c.candidates(3),
                CoreOrEngine::Direct(ref mut e) => e.candidates(3),
            };
            for c in cands {
                out.strip.push(c.text);
            }
            return Ok(out);
        }
        let x = if n <= item.xs.len() {
            item.xs[n - 1]
        } else {
            -1
        };
        let y = if n <= item.ys.len() {
            item.ys[n - 1]
        } else {
            -1
        };
        let last_ch = item.typed.chars().next_back().unwrap();
        let before = self.gate.readies();
        let k = Key {
            sym: char_sym(last_ch),
            mods: 0,
            release: false,
            x,
            y,
            repeat: false,
        };
        let (list, hi) = match self.inner {
            CoreOrEngine::Session(ref mut c) => {
                c.key(&k);
                c.settle();
                self.gate.wait_ready(before)?;
                (c.candidates(20), c.highlighted())
            }
            CoreOrEngine::Direct(ref mut e) => {
                e.key(&k);
                e.settle();
                self.gate.wait_ready(before)?;
                (e.candidates(20), e.highlighted())
            }
        };
        out.committed = if hi >= 0 && (hi as usize) < list.len() {
            list[hi as usize].text.clone()
        } else {
            item.typed.clone()
        };
        for c in list {
            if c.text != item.typed {
                out.strip.push(c.text);
            }
        }
        Ok(out)
    }

    fn commit_turn(&mut self, item: &Item, send: bool) -> Result<Output, String> {
        let mut out = Output::default();
        let CoreOrEngine::Session(ref mut c) = self.inner else {
            return Ok(out);
        };
        if let Some(e) = c.engine(Lang::English) {
            e.clear();
        }
        let _ = c.take_commit();
        if !item.context.is_empty() {
            let before = self.gate.readies();
            c.set_context(&format!("{} ", item.context), "", false);
            self.gate.wait_ready(before)?;
        }
        let turn = if item.target.is_empty() {
            &item.typed
        } else {
            &item.target
        };
        let mut committed_turn = String::new();
        let turn_len = turn.chars().count();
        for (i, ch) in turn.chars().enumerate() {
            if is_word_char(ch) {
                let x = if item.xs.len() == turn_len {
                    item.xs[i]
                } else {
                    -1
                };
                let y = if item.ys.len() == turn_len {
                    item.ys[i]
                } else {
                    -1
                };
                c.key(&Key {
                    sym: char_sym(ch),
                    mods: 0,
                    release: false,
                    x,
                    y,
                    repeat: false,
                });
            } else {
                if c.engine(Lang::English).is_some_and(|e| e.composing()) {
                    c.flush();
                    committed_turn.push_str(&c.take_commit());
                }
                let handled = c.key(&Key::press(char_sym(ch), 0));
                let com = c.take_commit();
                committed_turn.push_str(&com);
                if !handled && com.is_empty() && (ch as u32) >= 0x20 {
                    committed_turn.push(ch);
                }
            }
        }
        if c.engine(Lang::English).is_some_and(|e| e.composing()) {
            c.flush();
            committed_turn.push_str(&c.take_commit());
        }
        if send {
            c.key(&Key::press(keysym::RETURN, 0));
            committed_turn.push_str(&c.take_commit());
            let before = self.gate.readies();
            c.set_context("", "", false);
            self.gate.wait_ready(before)?;
        }
        while committed_turn.ends_with(' ') || committed_turn.ends_with('\n') {
            committed_turn.pop();
        }
        out.committed = committed_turn;
        Ok(out)
    }
}

fn main() {
    let args: Vec<String> = env::args().collect();
    if env::var_os("SEBTYPE_FIXED_NOW").is_none() {
        env::set_var("SEBTYPE_FIXED_NOW", "1735689600");
    }
    let rc = run_english_harness(&args, |stack_args| {
        if stack_args.len() != 3 && stack_args.len() != 4 {
            return Err("core stack: LAYOUT DICT MODEL [session=0|1]".to_owned());
        }
        let session = if stack_args.len() == 4 {
            match stack_args[3].as_str() {
                "session=1" => true,
                "session=0" => false,
                other => return Err(format!("core stack: unknown option {other}")),
            }
        } else {
            false
        };
        Ok(Box::new(CoreStack::new(
            &stack_args[0],
            &stack_args[1],
            &stack_args[2],
            session,
        )?))
    });
    process::exit(rc);
}
