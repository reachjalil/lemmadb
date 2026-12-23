// Generated from engine/lemma_index/src/lib.rt by engine/tools/generate.py. Change it there.

//! An ordered index of (key, row id) pairs, held in two levels: a list of
//! pages, each a sorted list of entries. Contracts see one sorted list of pairs.

/// The most entries that a page holds.
const PAGE: usize = 128;

pub struct Entry {
    pub key: Vec<u8>,
    pub id: u64,
}

pub struct Index {
    pages: Vec<Vec<Entry>>,
    count: usize,
}

// ---- Order

/// 0 if `a` is less, 1 if they are equal, 2 if it is greater.
fn compare_ids(a: u64, b: u64) -> u8 {
    if a < b {
        return 0;
    }
    if b < a { 2 } else { 1 }
}

/// The same for two keys. Where one starts with the other, the longer is greater.
pub fn compare_bytes(a: &[u8], b: &[u8]) -> u8 {
    let mut left = a;
    let mut right = b;
    'words: while left.len() >= 8 && right.len() >= 8 {
        let Some((x, xs)) = left.split_first_chunk::<8>() else { return 1 };
        let Some((y, ys)) = right.split_first_chunk::<8>() else { return 1 };
        let p = u64::from_be_bytes(*x);
        let q = u64::from_be_bytes(*y);
        if p < q {
            return 0;
        }
        if q < p {
            return 2;
        }
        left = xs;
        right = ys;
    }
    let mut i = 0;
    'scan: while i < left.len() && i < right.len() {
        if left[i] < right[i] {
            return 0;
        }
        if right[i] < left[i] {
            return 2;
        }
        i += 1;
    }
    if i < right.len() {
        return 0;
    }
    if i < left.len() { 2 } else { 1 }
}

/// By key, and then by id.
fn compare_entry(entry: &Entry, key: &[u8], id: u64) -> u8 {
    let order = compare_bytes(&entry.key, key);
    if order == 1 { compare_ids(entry.id, id) } else { order }
}

// ---- Searching

/// How many entries of the page are before (key, id).
fn find_in_page(page: &[Entry], key: &[u8], id: u64) -> usize {
    let mut low = 0;
    let mut high = page.len();
    'halve: while low < high {
        let middle = low + (high - low) / 2;
        if compare_entry(&page[middle], key, id) == 0 {
            low = middle + 1;
        } else {
            high = middle;
        }
    }
    low
}

/// The last page whose first entry isn't after (key, id), or else the first page.
fn find_page(pages: &[Vec<Entry>], key: &[u8], id: u64) -> usize {
    let mut low = 0;
    let mut high = pages.len();
    'halve: while low < high {
        let middle = low + (high - low) / 2;
        if compare_entry(&pages[middle][0], key, id) == 2 {
            high = middle;
        } else {
            low = middle + 1;
        }
    }
    if low == 0 { 0 } else { low - 1 }
}

fn is_at(page: &[Entry], i: usize, key: &[u8], id: u64) -> bool {
    if i < page.len() { compare_entry(&page[i], key, id) == 1 } else { false }
}

// ---- Changing one page

/// Where a page is cut that got too large by an entry at place `i`. Keys often come in order, and after a cut in
/// the middle every page behind them would stay half empty.
fn cut_after(i: usize) -> usize {
    if i == PAGE { PAGE } else { PAGE / 2 }
}

/// Takes all but the first `front` entries out of a page, which then has no more room than it needs.
fn cut_off(page: &mut Vec<Entry>, front: usize) -> Vec<Entry> {
    let back = page.split_off(front);
    page.shrink_to_fit();
    back
}

/// Moves what page `p` has behind its first `front` entries to a page of its own.
fn split(pages: &mut Vec<Vec<Entry>>, p: usize, front: usize) {
    let back = cut_off(&mut pages[p], front);
    pages.insert(p + 1, back);
}

/// Puts an entry at place `i` of page `p`, and splits the page if it gets too large.
fn put_at(pages: &mut Vec<Vec<Entry>>, p: usize, i: usize, entry: Entry) {
    pages[p].insert(i, entry);
    if pages[p].len() > PAGE {
        split(pages, p, cut_after(i));
    }
}

/// Removes the entry at place `i` of page `p`, and the page too if that was its last.
fn cut_at(pages: &mut Vec<Vec<Entry>>, p: usize, i: usize) {
    let _gone = pages[p].remove(i);
    if pages[p].len() == 0 {
        let _empty = pages.remove(p);
    }
}

fn next_count(count: usize) -> usize {
    if count == usize::MAX {
        // No heap has room for this many entries. Asking for it stops the program, as `Vec` does.
        let mut room: Vec<u8> = Vec::new();
        room.reserve(count);
    }
    count + 1
}

// ---- Walking

fn is_under(key: &[u8], high: Option<&[u8]>) -> bool {
    match high {
        None => true,
        Some(bound) => compare_bytes(key, bound) == 0,
    }
}

/// Appends ids from place `from` of a page on. False if the walk ends here, at `limit` or `high`.
fn walk_page(page: &[Entry], from: usize, high: Option<&[u8]>, limit: usize, out: &mut Vec<u64>) -> bool {
    let mut i = from;
    'walk: while i < page.len() {
        if out.len() >= limit {
            return false;
        }
        if !is_under(&page[i].key, high) {
            return false;
        }
        out.push(page[i].id);
        i += 1;
    }
    true
}

/// The walk from place `place` of page `start`, through the pages after it.
fn walk_pages(pages: &[Vec<Entry>], start: usize, place: usize, high: Option<&[u8]>, limit: usize) -> Vec<u64> {
    let mut out = Vec::new();
    let mut p = start;
    let mut from = place;
    'pages: while p < pages.len() {
        if !walk_page(&pages[p], from, high, limit, &mut out) {
            return out;
        }
        p += 1;
        from = 0;
    }
    out
}

/// Appends the pairs with `low <= key < high` from place `from` of a page on, in order. False if the copy
/// ends here, at `limit` or `high`.
fn copy_page(
    page: &[Entry],
    from: usize,
    low: &[u8],
    high: &[u8],
    limit: usize,
    out: &mut Vec<(Vec<u8>, u64)>,
) -> bool {
    let mut i = from;
    'copy: while i < page.len() {
        if out.len() >= limit {
            return false;
        }
        if compare_bytes(&page[i].key, high) != 0 {
            return false;
        }
        if compare_bytes(&page[i].key, low) != 0 {
            out.push((page[i].key.as_slice().to_vec(), page[i].id));
        }
        i += 1;
    }
    true
}

/// The copy from place `place` of page `start`, through the pages after it.
fn copy_pages(
    pages: &[Vec<Entry>],
    start: usize,
    place: usize,
    low: &[u8],
    high: &[u8],
    limit: usize,
) -> Vec<(Vec<u8>, u64)> {
    let mut out = Vec::new();
    let mut p = start;
    let mut from = place;
    'pages: while p < pages.len() {
        if !copy_page(&pages[p], from, low, high, limit, &mut out) {
            return out;
        }
        p += 1;
        from = 0;
    }
    out
}

/// The place that is `count` pairs before place `i` of page `p`, or else the first place.
fn step_back(pages: &[Vec<Entry>], p: usize, i: usize, count: usize) -> (usize, usize) {
    let mut page = p;
    let mut from = i;
    let mut left = count;
    'back: while from < left && page > 0 {
        left -= from;
        page -= 1;
        from = pages[page].len();
    }
    (page, if from > left { from - left } else { 0 })
}

fn sizes_of(pages: &[Vec<Entry>]) -> Vec<usize> {
    let mut sizes = Vec::new();
    'each: for page in pages {
        sizes.push(page.len());
    }
    sizes
}

impl Index {
    pub fn new() -> Index {
        Index { pages: Vec::new(), count: 0 }
    }

    /// False if the pair is already there.
    pub fn insert(&mut self, key: Vec<u8>, id: u64) -> bool {
        if self.pages.len() == 0 {
            let mut page = Vec::new();
            page.push(Entry { key, id });
            self.pages.push(page);
            self.count = 1;
            return true;
        }
        let p = find_page(&self.pages, &key, id);
        let i = find_in_page(&self.pages[p], &key, id);
        if is_at(&self.pages[p], i, &key, id) {
            return false;
        }
        self.count = next_count(self.count);
        put_at(&mut self.pages, p, i, Entry { key, id });
        true
    }

    /// False if the pair isn't there.
    pub fn remove(&mut self, key: &[u8], id: u64) -> bool {
        if self.pages.len() == 0 {
            return false;
        }
        let p = find_page(&self.pages, key, id);
        let i = find_in_page(&self.pages[p], key, id);
        if !is_at(&self.pages[p], i, key, id) {
            return false;
        }
        self.count -= 1;
        cut_at(&mut self.pages, p, i);
        true
    }

    /// The ids of the first `limit` pairs with `low <= key < high`, in order of (key, id).
    pub fn range(&self, low: &[u8], high: Option<&[u8]>, limit: usize) -> Vec<u64> {
        if self.pages.len() == 0 {
            return Vec::new();
        }
        // No id is less than 0, so this is the place of the first key that isn't less than `low`.
        let p = find_page(&self.pages, low, 0);
        let from = find_in_page(&self.pages[p], low, 0);
        walk_pages(&self.pages, p, from, high, limit)
    }

    /// The first `limit` pairs with `low <= key < high`, in order of (key, id).
    pub fn first_in(&self, low: &[u8], high: &[u8], limit: usize) -> Vec<(Vec<u8>, u64)> {
        if self.pages.len() == 0 {
            return Vec::new();
        }
        let p = find_page(&self.pages, low, 0);
        let from = find_in_page(&self.pages[p], low, 0);
        copy_pages(&self.pages, p, from, low, high, limit)
    }

    /// The last `limit` pairs with `low <= key < high`, in the same order.
    pub fn last_in(&self, low: &[u8], high: &[u8], limit: usize) -> Vec<(Vec<u8>, u64)> {
        if self.pages.len() == 0 {
            return Vec::new();
        }
        let p = find_page(&self.pages, high, 0);
        let before = find_in_page(&self.pages[p], high, 0);
        let (start, place) = step_back(&self.pages, p, before, limit);
        copy_pages(&self.pages, start, place, low, high, limit)
    }

    pub fn len(&self) -> usize {
        self.count
    }

    /// How many pairs each page has.
    pub fn pages(&self) -> Vec<usize> {
        sizes_of(&self.pages)
    }
}
