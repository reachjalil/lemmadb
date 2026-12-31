//! What operators and functions do with arrays. `bind` has seen to it that the entries of all of them are of one type.

use super::ast::Binary;
use super::eval::{Set, check_size, is_null, is_true, listed, size};
use super::types::array::{Array, room};
use super::types::{Style, Type, check_text};
use crate::{Error, Value};
use lemmadb_core::lemma_row::copy_value;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Act {
    /// An array of these entries
    Make,
    /// An array of these rows, which are arrays
    Stack,
    /// `array_fill`
    Fill,
    /// `||`. The flags say which side is an entry and no array.
    Join(bool, bool),
    /// `string_to_array`
    Split,
    /// `a[1]`
    Entry,
    /// SET a[i] = x, a[j:k] = y. Each value follows its dimension count, slice flag and bounds.
    Assign,
    /// `a[1:2]`. The bounds stand in pairs behind the array, and a flag is one that was left out.
    Part,
    /// `@>`
    Contains,
    /// `&&`
    Overlaps,
    /// `cardinality`
    Count,
    /// `array_ndims`
    Depth,
    /// `array_dims`
    Dims,
    /// `array_length`
    Length,
    /// `array_lower`
    Lower,
    /// `array_upper`
    Upper,
    /// `array_position`
    Position,
    /// `array_positions`
    Positions,
    /// `array_remove`
    Remove,
    /// `array_replace`
    Replace,
    /// `array_to_string`
    Text,
    /// The numbers of the entries, for `generate_subscripts`
    Subscripts,
    /// The array itself, for `unnest`
    Same,
}

impl Act {
    /// What it gives for arrays with entries of this type
    pub fn call(self, kind: Type, args: &[Value], style: Style) -> Result<Value, Error> {
        if self == Act::Assign {
            return assign(kind, args);
        }
        // How many arguments can't be NULL without the result being one. An array of a NULL is none.
        let strict = match self {
            Act::Make | Act::Stack | Act::Fill | Act::Join(..) => 0,
            Act::Split | Act::Text | Act::Position | Act::Positions | Act::Remove | Act::Replace => 1,
            _ => args.len(),
        };
        if args[..strict].iter().any(is_null) || self == Act::Join(false, false) && args.iter().all(is_null) {
            return Ok(Value::Null);
        }
        let array = match (self, args) {
            (Act::Make, entries) => Array::list(entries.iter().map(copy_value))?,
            (Act::Stack, rows) => {
                let rows = arrays(rows.iter()).collect::<Result<Vec<_>, _>>()?;
                let bounds = rows.iter().map(|row| &row.bounds).max().cloned().unwrap_or_default();
                let fits = rows.iter().all(|row| row.bounds == bounds);
                let array = stack(rows, &bounds)?;
                let wrong = "multidimensional arrays must have array expressions with matching dimensions";
                if fits { array } else { return Err(Error::new("2202E", wrong)) }
            }
            (Act::Fill, [entry, lists @ ..]) => fill(entry, lists)?,
            (Act::Join(is_first, is_last), [one, other]) => {
                let side = |it: &Value, is_entry| match is_entry {
                    true => Array { bounds: Vec::new(), entries: vec![copy_value(it)] },
                    false => Array::of(it),
                };
                join(side(one, is_first), side(other, is_last))?
            }
            (Act::Split, [Value::Text(text), more @ ..]) => split(check_text(text)?, more)?,
            (Act::Same, [array]) => return Ok(copy_value(array)),
            (_, [array, args @ ..]) => return self.on(Array::of(array), kind, args, style),
            _ => Array::default(),
        };
        Ok(array.keep(kind))
    }

    /// What it gives for one array and the other arguments
    fn on(self, mut array: Array, kind: Type, args: &[Value], style: Style) -> Result<Value, Error> {
        let is = |entry: &Value, other: &Value| kind.compare(entry, other) == 1;
        Ok(match (self, args) {
            (Act::Entry, at) => place(&array.bounds, at).map_or(Value::Null, |place| array.entries.swap_remove(place)),
            (Act::Part, bounds) => part(array, bounds)?.keep(kind),
            (Act::Contains | Act::Overlaps, [other]) => {
                let (all, other) = (Set::new(array.entries), Array::of(other).entries);
                let mut found = other.iter().map(|entry| is_true(&all.has(Binary::Equal, entry)));
                Value::Flag(if self == Act::Contains { found.all(|it| it) } else { found.any(|it| it) })
            }
            (Act::Count, _) => Value::Int(array.entries.len() as i64),
            (Act::Depth | Act::Dims, _) if array.bounds.is_empty() => Value::Null,
            (Act::Depth, _) => Value::Int(array.bounds.len() as i64),
            (Act::Dims, _) => Value::Text(array.dims().into()),
            (Act::Length | Act::Lower | Act::Upper | Act::Subscripts, [Value::Int(at), is_back @ ..]) => {
                let bound = usize::try_from(at - 1).ok().and_then(|at| array.bounds.get(at));
                let Some((size, first)) = bound.map(|it| (i64::from(it.0), i64::from(it.1))) else {
                    return Ok(Value::Null);
                };
                let last = first + size - 1;
                let is_back = is_back.iter().any(is_true);
                let number = |place| Value::Int(if is_back { last - place } else { first + place });
                match self {
                    Act::Length => Value::Int(size),
                    Act::Lower => Value::Int(first),
                    Act::Upper => Value::Int(last),
                    _ => Array::list((0..size).map(number))?.keep(Type::Int4),
                }
            }
            (Act::Position | Act::Positions | Act::Remove, _) if array.bounds.len() > 1 => {
                let what = if self == Act::Remove { "removing elements from" } else { "searching for elements in" };
                return Err(Error::new("0A000", format!("{what} multidimensional arrays is not supported")));
            }
            (Act::Position | Act::Positions, [wanted, start @ ..]) => {
                let start = match start {
                    [] => i64::MIN,
                    [Value::Int(start)] => *start,
                    // PostgreSQL only looks at this if there is something to find.
                    _ if array.entries.iter().all(|entry| is_null(wanted) && !is_null(entry)) => {
                        return Ok(Value::Null);
                    }
                    _ => return Err(Error::new("22004", "initial position must not be null")),
                };
                let first = array.bounds.first().map_or(1, |(_, first)| i64::from(*first));
                let places = (first..).zip(&array.entries).filter(|(at, entry)| *at >= start && is(entry, wanted));
                let mut places = places.map(|(at, _)| Value::Int(at));
                match self {
                    Act::Position => places.next().unwrap_or(Value::Null),
                    _ => Array::list(places)?.keep(Type::Int4),
                }
            }
            (Act::Remove, [gone]) => {
                array.entries.retain(|entry| !is(entry, gone));
                let size = array.entries.len() as i32;
                Array::new(array.bounds.iter().map(|(_, first)| (size, *first)).collect(), array.entries)?.keep(kind)
            }
            (Act::Replace, [old, new]) => {
                let count = array.entries.iter().filter(|entry| is(entry, old)).count();
                check_size(count.saturating_mul(size(new)))?;
                array.entries.iter_mut().filter(|entry| is(entry, old)).for_each(|entry| *entry = copy_value(new));
                array.keep(kind)
            }
            (Act::Text, [Value::Text(between), null @ ..]) => {
                let shown: Vec<_> = array.entries.iter().map(|entry| kind.print_in(entry, style)).collect();
                listed(between, shown.iter().filter_map(|it| it.as_ref().map(|it| it.as_bytes()).or(text(null))))?
            }
            _ => Value::Null,
        })
    }
}

/// The text that stands for a NULL, if a function got one
fn text(null: &[Value]) -> Option<&[u8]> {
    if let [Value::Text(text)] = null { Some(text) } else { None }
}

/// The parts of a text. Behind it are what stands between them and what is a NULL among them. Without the first one each
/// character is a part, and if that is empty, the whole text is.
fn split<'t>(whole: &'t str, more: &[Value]) -> Result<Array, Error> {
    let between = if let [Value::Text(between), ..] = more { Some(check_text(between)?) } else { None };
    let parts: Box<dyn Iterator<Item = &'t str>> = match between {
        Some(between) if !between.is_empty() && !whole.is_empty() => Box::new(whole.split(between)),
        _ => Box::new(whole.split_inclusive(|_| between.is_none())),
    };
    let null = text(&more[1..]);
    Array::list(parts.map(|part| if Some(part.as_bytes()) == null { Value::Null } else { Value::Text(part.into()) }))
}

/// An array with this entry everywhere. The lists have the sizes of its dimensions, and maybe their lower bounds.
fn fill(entry: &Value, lists: &[Value]) -> Result<Array, Error> {
    if lists.iter().any(is_null) {
        return Err(Error::new("22004", "dimension array or low bound array cannot be null"));
    }
    let wrong = |detail| Error::new("2202E", "wrong number of array subscripts").detail(detail);
    let numbers = |list: &Value| {
        let list = Array::of(list);
        if list.bounds.len() > 1 {
            return Err(wrong("Dimension array must be one dimensional."));
        }
        let number = |it: &Value| if let Value::Int(it) = it { Some(*it as i32) } else { None };
        let numbers = list.entries.iter().map(number).collect::<Option<Vec<_>>>();
        numbers.ok_or_else(|| Error::new("22004", "dimension values cannot be null"))
    };
    let sizes = numbers(&lists[0])?;
    let firsts = lists.get(1).map_or_else(|| Ok(vec![1; sizes.len()]), numbers)?;
    if firsts.len() != sizes.len() {
        return Err(wrong("Low bound array has different size than dimensions array."));
    }
    let bounds: Vec<_> = sizes.into_iter().zip(firsts).collect();
    let count = room(&bounds)?;
    check_size(count.saturating_mul(size(entry)))?;
    Array::new(bounds, (0..count).map(|_| copy_value(entry)).collect())
}

/// These arrays one after the other, as long as a single one has room for all of their entries
fn arrays<'v>(values: impl Iterator<Item = &'v Value>) -> impl Iterator<Item = Result<Array, Error>> {
    let mut count = 0;
    values.map(move |value| {
        let array = Array::of(value);
        count += array.entries.len() as i32;
        room(&[(count, 1)]).map(|_| array)
    })
}

/// An array whose rows are arrays that all have these bounds
fn stack(rows: Vec<Array>, bounds: &[(i32, i32)]) -> Result<Array, Error> {
    let bounds = if bounds.is_empty() { Vec::new() } else { [&[(rows.len() as i32, 1)], bounds].concat() };
    Array::new(bounds, rows.into_iter().flat_map(|row| row.entries).collect())
}

/// What `array_agg` and `ARRAY(SELECT ..)` make of values of this type. Arrays become the rows of one.
pub fn gather<'v>(values: impl Iterator<Item = &'v Value> + Clone, kind: Type) -> Result<Value, Error> {
    check_size(values.clone().map(size).sum())?;
    let kept = |array: Array| {
        let array = array.keep(kind.each());
        check_size(size(&array)).map(|()| array)
    };
    if kind.element().is_none() {
        return kept(Array::list(values.map(copy_value))?);
    }
    let wrong = |code, what| Err(Error::new(code, format!("cannot accumulate {what}")));
    let mut rows: Vec<Array> = Vec::new();
    for (value, row) in values.clone().zip(arrays(values)) {
        let row = row?;
        match rows.first() {
            _ if is_null(value) => return wrong("22004", "null arrays"),
            None if row.bounds.is_empty() => return wrong("2202E", "empty arrays"),
            Some(first) if first.bounds != row.bounds => return wrong("2202E", "arrays of different dimensionality"),
            _ => rows.push(row),
        }
    }
    let bounds = rows.first().map_or(Vec::new(), |row| row.bounds.clone());
    kept(stack(rows, &bounds)?)
}

/// Where the entry with these subscripts is. There is none outside of the bounds, and each dimension needs one.
fn place(bounds: &[(i32, i32)], at: &[Value]) -> Option<usize> {
    let mut place = 0;
    for ((size, first), at) in bounds.iter().zip(at) {
        let Value::Int(at) = at else { return None };
        let at = usize::try_from(at - i64::from(*first)).ok()?;
        place = place * *size as usize + Some(at).filter(|at| *at < *size as usize)?;
    }
    (bounds.len() == at.len()).then_some(place)
}

/// Read expressions from the original row, then apply assignments to the same array in order.
fn assign(kind: Type, args: &[Value]) -> Result<Value, Error> {
    let mut array = Array::of(&args[0]);
    let mut rest = &args[1..];
    while let [Value::Int(depth), Value::Flag(slice), tail @ ..] = rest {
        let (bounds, tail) = tail.split_at(*depth as usize * if *slice { 2 } else { 1 });
        let value = &tail[0];
        rest = &tail[1..];
        if bounds.iter().any(is_null) {
            return Err(Error::new("22004", "array subscript in assignment must not be null"));
        }
        if *slice && is_null(value) {
            continue;
        }
        let source = if *slice { Array::of(value).entries } else { vec![copy_value(value)] };
        put(&mut array, *slice, bounds, source)?;
    }
    Ok(array.keep(kind))
}

/// Empty arrays take the specified bounds. Only a one-dimensional array can grow.
fn put(array: &mut Array, slice: bool, bounds: &[Value], source: Vec<Value>) -> Result<(), Error> {
    let width = if slice { 2 } else { 1 };
    let depth = bounds.len() / width;
    let old = array.bounds.len();
    if old != 0 && (depth > old || !slice && depth < old) {
        return Err(Error::new("2202E", "wrong number of array subscripts"));
    }
    let mut selected = Vec::new();
    let mut result = Vec::new();
    let span = |lo: i32, hi: i32| {
        let length = i64::from(hi) - i64::from(lo) + 1;
        i32::try_from(length)
            .map(|len| (len, lo))
            .map_err(|_| Error::new("54000", "array size exceeds the maximum allowed"))
    };
    for axis in 0..depth.max(old) {
        let existing = array.bounds.get(axis).map(|&(len, first)| (first, first + len - 1));
        let bound = |pos: usize, fallback: fn((i32, i32)) -> i32| match bounds.get(pos) {
            Some(Value::Int(n)) => Ok(*n as i32),
            _ => existing.map(fallback).ok_or_else(|| {
                Error::new("2202E", "array slice subscript must provide both boundaries").detail(
                    "When assigning to a slice of an empty array value, slice boundaries must be fully specified.",
                )
            }),
        };
        let lo = bound(axis * width, |(first, _)| first)?;
        let hi = if slice { bound(axis * width + 1, |(_, last)| last)? } else { lo };
        if old != 0 && hi < lo {
            return Err(Error::new("2202E", "upper bound cannot be less than lower bound"));
        }
        let (first, last) = existing.unwrap_or((lo, hi));
        if old > 1 && (lo < first || hi > last) {
            return Err(Error::new("2202E", "array subscript out of range"));
        }
        selected.push(span(lo, hi)?);
        result.push(span(lo.min(first), hi.max(last))?);
    }
    let count = room(&selected)?;
    let total = room(&result)?;
    if count == 0 {
        return Ok(());
    }
    if source.len() < count {
        return Err(Error::new("2202E", "source array too small"));
    }
    if old == 0 {
        array.entries = source.into_iter().take(count).collect();
    } else {
        if total > array.entries.len() {
            let shift = (array.bounds[0].1 - result[0].1) as usize;
            array.entries.resize_with(total, || Value::Null);
            array.entries.rotate_right(shift);
        }
        // Translate each source position in row-major order to its destination.
        for (mut index, value) in source.into_iter().take(count).enumerate() {
            let (mut dest, mut stride) = (0, 1);
            for (&(len, lo), &(size, first)) in selected.iter().zip(&result).rev() {
                dest += (index % len as usize + (lo - first) as usize) * stride;
                index /= len as usize;
                stride *= size as usize;
            }
            array.entries[dest] = value;
        }
    }
    array.bounds = result;
    Ok(())
}

/// The entries between these bounds. Dimensions without bounds stay as they are.
fn part(array: Array, bounds: &[Value]) -> Result<Array, Error> {
    let mut ranges = Vec::new();
    for (place, (size, first)) in array.bounds.iter().enumerate() {
        let (size, first) = (i64::from(*size), i64::from(*first));
        let bound =
            |at: usize| if let Some(Value::Int(it)) = bounds.get(2 * place + at) { Some(it - first) } else { None };
        ranges.push((size, bound(0).unwrap_or(0).max(0)..bound(1).unwrap_or(size).min(size - 1) + 1));
    }
    if bounds.len() > 2 * ranges.len() {
        return Ok(Array::default());
    }
    let is_in = |place: usize| {
        let mut rest = place as i64;
        ranges.iter().rev().all(|(size, range)| {
            let at = rest % size;
            rest /= size;
            range.contains(&at)
        })
    };
    let entries = array.entries.into_iter().enumerate().filter(|(place, _)| is_in(*place)).map(|(_, entry)| entry);
    let entries = entries.collect();
    Array::new(ranges.iter().map(|(_, range)| ((range.end - range.start).max(0) as i32, 1)).collect(), entries)
}

/// One array behind the other. If one has a dimension less, it is a row of the other, and an entry has no dimensions.
fn join(one: Array, other: Array) -> Result<Array, Error> {
    let is_first = one.bounds.len() >= other.bounds.len();
    let (large, small) = if is_first { (&one, &other) } else { (&other, &one) };
    let (Some(((count, first), row)), false) = (large.bounds.split_first(), small.entries.is_empty()) else {
        let is_list = large.bounds.is_empty();
        let entries = one.entries.into_iter().chain(other.entries).collect();
        return if is_list {
            Array::list(entries)
        } else {
            Array::new(if is_first { one.bounds } else { other.bounds }, entries)
        };
    };
    let (more, small_row) = match small.bounds.split_first() {
        Some(((more, _), row)) if small.bounds.len() == large.bounds.len() => (*more, row),
        None if !row.is_empty() => return Err(Error::new("22000", "argument must be empty or one-dimensional array")),
        _ => (1, &small.bounds[..]),
    };
    if row != small_row {
        let what = match large.bounds.len() - small.bounds.len() {
            0 => "with differing element dimensions".to_string(),
            1 => "with differing dimensions".to_string(),
            _ => format!("of {} and {} dimensions", one.bounds.len(), other.bounds.len()),
        };
        let detail = format!("Arrays {what} are not compatible for concatenation.");
        return Err(Error::new("2202E", "cannot concatenate incompatible arrays").detail(detail));
    }
    let bounds = [&[(count + more, *first)], row].concat();
    Array::new(bounds, one.entries.into_iter().chain(other.entries).collect())
}
