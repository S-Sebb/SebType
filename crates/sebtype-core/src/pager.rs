// SebType core: paging helpers for engines that hand the core their whole candidate list. Apache-2.0, SebType.

use crate::engine::Engine;
use crate::types::{Candidate, Field, Key, Page};

/// The page that holds the highlighted candidate (the first page when none is).
pub fn page_start<E: Engine + ?Sized>(e: &mut E) -> i32 {
    let size = e.page_size();
    let h = e.highlighted();
    if size > 0 && h > 0 {
        h / size * size
    } else {
        0
    }
}

pub fn default_page<E: Engine + ?Sized>(e: &mut E) -> Page {
    let mut page = Page::default();
    let size = e.page_size();
    let start = page_start(e);
    let h = e.highlighted();
    if size <= 0 {
        return page;
    }
    for i in start..start + size {
        let Some(c) = e.candidate_at(i) else {
            break;
        };
        if i == h {
            page.cursor = i - start;
        }
        page.labels.push(e.label(i - start));
        page.items.push(c);
    }
    page.has_prev = start > 0;
    page.has_next = e.candidate_at(start + size).is_some();
    page
}

pub fn default_candidates<E: Engine + ?Sized>(e: &mut E, max: i32) -> Vec<Candidate> {
    let mut list = Vec::new();
    for i in 0..max {
        let Some(c) = e.candidate_at(i) else {
            break;
        };
        list.push(c);
    }
    list
}

pub fn default_try_typing<E: Engine + ?Sized>(
    e: &mut E,
    text: &str,
    max: i32,
    field: Field,
) -> Vec<Candidate> {
    e.set_field(Field::Text);
    e.clear();
    for b in text.bytes() {
        e.key(&Key::press(b as u32, 0));
    }
    e.settle();
    let list = e.candidates(max);
    e.clear();
    let _ = e.take_commit();
    let _ = e.take_edit();
    e.set_field(field);
    list
}

pub fn default_select<E: Engine + ?Sized>(e: &mut E, index_on_page: i32) {
    let start = page_start(e);
    e.select_at(start + index_on_page);
}

pub fn default_change_page<E: Engine + ?Sized>(e: &mut E, next: bool) {
    let size = e.page_size();
    let start = page_start(e);
    if next && e.candidate_at(start + size).is_some() {
        e.highlight_at(start + size);
    } else if !next && start > 0 {
        e.highlight_at(start - size);
    }
}
