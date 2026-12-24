//! A throwaway: each thread keeps some of the memory that it has freed for the next one who asks for as much.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::UnsafeCell;
use std::ptr::null_mut;

/// Steps of 16 bytes up to 1024, and then 2, 4, 8, 16, 32 and 64 KiB
const CLASSES: usize = 64 + 6;
const LARGEST: usize = 64 << 10;

/// The class of a size, and how many bytes all of that class have
const fn class_of(size: usize) -> (usize, usize) {
    if size <= 1024 {
        let class = size.saturating_sub(1) / 16;
        return (class, (class + 1) * 16);
    }
    let bits = usize::BITS - (size - 1).leading_zeros();
    (bits as usize - 11 + 64, 1 << bits)
}

const fn size_of(class: usize) -> usize {
    if class < 64 { (class + 1) * 16 } else { 2048 << (class - 64) }
}

/// How many of a size a thread keeps: 16 KiB of each, but at least 2 and at most 64
const fn most(size: usize) -> u32 {
    let most = (16 << 10) / size;
    if most < 2 {
        2
    } else if most > 64 {
        64
    } else {
        most as u32
    }
}

struct Lists {
    heads: [*mut u8; CLASSES],
    counts: [u32; CLASSES],
}

struct Own(UnsafeCell<Lists>);

impl Drop for Own {
    fn drop(&mut self) {
        let lists = self.0.get_mut();
        for (class, head) in lists.heads.iter_mut().enumerate() {
            while !head.is_null() {
                // Safety: each block in a list came from the system with this layout, and has the next one in it.
                unsafe {
                    let next = *head.cast::<*mut u8>();
                    System.dealloc(*head, Layout::from_size_align_unchecked(size_of(class), 16));
                    *head = next;
                }
            }
        }
    }
}

thread_local! {
    static OWN: Own = const { Own(UnsafeCell::new(Lists { heads: [null_mut(); CLASSES], counts: [0; CLASSES] })) };
}

pub struct Keep;

fn is_kept(layout: Layout) -> bool {
    layout.size() <= LARGEST && layout.align() <= 16
}

unsafe impl GlobalAlloc for Keep {
    #[inline]
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        if !is_kept(layout) {
            return unsafe { System.alloc(layout) };
        }
        let (class, size) = class_of(layout.size());
        let found = OWN.try_with(|own| unsafe {
            let lists = &mut *own.0.get();
            let head = lists.heads[class];
            if !head.is_null() {
                lists.heads[class] = *head.cast::<*mut u8>();
                lists.counts[class] -= 1;
            }
            head
        });
        match found {
            Ok(head) if !head.is_null() => head,
            _ => unsafe { System.alloc(Layout::from_size_align_unchecked(size, 16)) },
        }
    }

    #[inline]
    unsafe fn dealloc(&self, block: *mut u8, layout: Layout) {
        if !is_kept(layout) {
            return unsafe { System.dealloc(block, layout) };
        }
        let (class, size) = class_of(layout.size());
        let is_taken = OWN.try_with(|own| unsafe {
            let lists = &mut *own.0.get();
            let is_taken = lists.counts[class] < most(size);
            if is_taken {
                *block.cast::<*mut u8>() = lists.heads[class];
                lists.heads[class] = block;
                lists.counts[class] += 1;
            }
            is_taken
        });
        if is_taken != Ok(true) {
            unsafe { System.dealloc(block, Layout::from_size_align_unchecked(size, 16)) };
        }
    }

    #[inline]
    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        if !is_kept(layout) {
            return unsafe { System.alloc_zeroed(layout) };
        }
        let block = unsafe { self.alloc(layout) };
        if !block.is_null() {
            unsafe { block.write_bytes(0, layout.size()) };
        }
        block
    }

    #[inline]
    unsafe fn realloc(&self, block: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        let new = unsafe { Layout::from_size_align_unchecked(size, layout.align()) };
        match (is_kept(layout), is_kept(new)) {
            (false, false) => return unsafe { System.realloc(block, layout, size) },
            (true, true) if class_of(layout.size()).0 == class_of(size).0 => return block,
            _ => {}
        }
        let moved = unsafe { self.alloc(new) };
        if !moved.is_null() {
            unsafe {
                moved.copy_from_nonoverlapping(block, layout.size().min(size));
                self.dealloc(block, layout);
            }
        }
        moved
    }
}
