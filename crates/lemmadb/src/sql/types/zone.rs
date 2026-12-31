//! Time zones: how far the clocks of a place are ahead of UTC, and when that changes.
//!
//! The rules stand in files that most systems have, one for each zone, in the form of RFC 9636. A file is read when
//! somebody names its zone, and what it says stays in memory.

use super::TIMESTAMP;
use super::interval::Interval;
use super::time::{EPOCH, MOMENTS, SECOND, date_of, days_of};
use crate::Error;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};
use std::{env, fs, str};

/// The seconds of a day
const DAY: i64 = 86_400;
/// The seconds of 400 years. After these the calendar repeats itself, and so do the rules of a zone.
const CYCLE: i64 = 146_097 * DAY;

/// Other names of UTC, which need no file
const UTC: &str = "UTC GMT UCT Zulu Universal Greenwich Etc/UTC Etc/GMT Etc/UCT Etc/Zulu Etc/Universal Etc/Greenwich";

/// How many hours ahead of UTC an abbreviation is, if the zone of the session has no such one. Those whose hours have
/// changed, such as MSK, aren't here.
const SHORT: [(i64, &str); 17] = [
    (-10, "HST"),
    (-9, "AKST"),
    (-8, "PST AKDT"),
    (-7, "MST PDT"),
    (-6, "CST MDT"),
    (-5, "EST CDT"),
    (-4, "AST EDT"),
    (0, "Z UTC GMT UT UCT ZULU WET"),
    (1, "CET MET MEZ BST"),
    (2, "EET CEST MEST MESZ IST SAST"),
    (3, "EEST EAT"),
    (8, "HKT AWST"),
    (9, "JST KST"),
    (10, "AEST"),
    (11, "AEDT"),
    (12, "NZST"),
    (13, "NZDT"),
];

/// No file of a zone has as many bytes.
const LONGEST: u64 = 1 << 20;

/// An abbreviation, with zeros behind it. Without one, or if it is too long, there are only zeros.
type Short = [u8; 10];

fn short(name: &str) -> Short {
    let mut short = Short::default();
    if let Some(place) = short.get_mut(..name.len()) {
        place.copy_from_slice(name.as_bytes());
    }
    short
}

#[derive(Clone, Copy)]
pub enum Zone {
    /// Always so many seconds ahead of UTC, and what its time is called if the name of the zone says that
    Fixed(i64, Short),
    Rules(&'static Rules),
}

impl Default for Zone {
    fn default() -> Zone {
        fixed(0)
    }
}

pub(super) fn fixed(ahead: i64) -> Zone {
    Zone::Fixed(ahead, Short::default())
}

/// What a file says about a zone
pub struct Rules {
    /// From which second since 2000 on another kind of time holds, and its place among the `kinds`
    changes: Vec<(i64, usize)>,
    /// How many seconds a kind of time is ahead of UTC, its abbreviation, and whether it is one of summer. The first one
    /// holds before all changes.
    kinds: Vec<(i64, String, bool)>,
    /// Whether the last 400 years of changes come again and again
    repeats: bool,
}

impl Rules {
    /// The kind of time at a second, and the next change after it
    fn at(&self, second: i64) -> (usize, Option<(i64, usize)>) {
        let back = match self.changes.last() {
            Some((last, _)) if self.repeats && second >= *last => ((second - last) / CYCLE + 1) * CYCLE,
            _ => 0,
        };
        let next = self.changes.partition_point(|(from, _)| *from <= second - back);
        let now = next.checked_sub(1).map_or(0, |at| self.changes[at].1);
        (now, self.changes.get(next).map(|(from, kind)| (from + back, *kind)))
    }

    /// The kind of time with this abbreviation: the last one up to this second, or else the one that comes next
    fn short(&self, name: &str, second: i64) -> Option<i64> {
        let is_it = |kind: &usize| self.kinds[*kind].1.eq_ignore_ascii_case(name);
        // There are hundreds of changes, but only a few kinds of time.
        (0..self.kinds.len()).find(is_it)?;
        let (before, after) = self.changes.split_at(self.changes.partition_point(|(from, _)| *from <= second));
        let mut kinds = before.iter().rev().map(|it| it.1).chain([0]).chain(after.iter().map(|it| it.1));
        kinds.find(is_it).map(|kind| self.kinds[kind].0)
    }

    /// Whether this abbreviation has stood for more than one kind of time
    fn has_several(&self, name: &str) -> bool {
        let mut kinds = self.kinds.iter().filter(|kind| kind.1.eq_ignore_ascii_case(name));
        kinds.next().is_some_and(|first| kinds.any(|kind| (kind.0, kind.2) != (first.0, first.2)))
    }

    /// Reads a file. `None` says that it isn't one of a zone, or a damaged one, or that it counts leap seconds, which SQL
    /// doesn't have.
    pub fn read(file: &[u8]) -> Option<Rules> {
        let mut rest = file;
        // The first part of a file is for programs that know only 32 bits.
        let [utc, standard, leaps, changes, kinds, letters] = counts(&mut rest)?;
        take(&mut rest, 5 * changes + 6 * kinds + letters + 8 * leaps + standard + utc)?;
        let [utc, standard, leaps, changes, kinds, letters] = counts(&mut rest)?;
        let seconds = take(&mut rest, 8 * changes)?.as_chunks().0;
        let places = take(&mut rest, changes)?;
        let kinds = take(&mut rest, 6 * kinds)?.as_chunks().0;
        let letters = take(&mut rest, letters)?;
        take(&mut rest, 12 * leaps + standard + utc)?;
        let kind = |[a, b, c, d, summer, name]: &[u8; 6]| {
            let name = letters.get(usize::from(*name)..)?.split(|byte| *byte == 0).next()?;
            Some((i32::from_be_bytes([*a, *b, *c, *d]).into(), str::from_utf8(name).ok()?.to_string(), *summer != 0))
        };
        // Some files begin with a change long before all moments.
        let since = |second: &[u8; 8]| {
            let second = i64::from_be_bytes(*second).saturating_add(EPOCH * DAY);
            second.clamp(MOMENTS.start() / SECOND, MOMENTS.end() / SECOND)
        };
        let mut rules = Rules {
            changes: seconds.iter().map(since).zip(places.iter().map(|place| usize::from(*place))).collect(),
            kinds: kinds.iter().map(kind).collect::<Option<_>>()?,
            repeats: false,
        };
        let is_whole = leaps == 0 && rules.kinds.len() > places.iter().copied().max().unwrap_or(0).into();
        let (line, _) = str::from_utf8(rest).ok()?.strip_prefix('\n')?.split_once('\n')?;
        rules.go_on(line).filter(|()| is_whole)?;
        let is_near = rules.kinds.iter().all(|(ahead, ..)| ahead.abs() < DAY);
        (is_near && rules.changes.is_sorted_by_key(|it| it.0)).then_some(rules)
    }

    /// Adds what the last line of a file says about the time after its changes, such as `CET-1CEST,M3.5.0,M10.5.0/3`.
    fn go_on(&mut self, mut line: &str) -> Option<()> {
        if line.is_empty() {
            return Some(());
        }
        let standard = (name(&mut line)?.to_string(), -clock(&mut line)?);
        if line.is_empty() {
            return Some(());
        }
        let summer = name(&mut line)?.to_string();
        let ahead = if line.starts_with(',') { standard.1 + 3600 } else { -clock(&mut line)? };
        let (begin, end) = (turn(&mut line)?, turn(&mut line)?);
        let (last, _) = *self.changes.last()?;
        let (year, ..) = date_of(last.div_euclid(DAY));
        let place = self.kinds.len();
        // Each of them comes when the clocks show its time, and these still go by the time before it.
        let of_year = |year| [(begin.second(year) - standard.1, place + 1), (end.second(year) - ahead, place)];
        let mut more: Vec<_> = (year..=year + 401).flat_map(of_year).filter(|(from, _)| *from > last).collect();
        more.sort_unstable();
        self.changes.extend(more);
        self.kinds.extend([(standard.1, standard.0, false), (ahead, summer, true)]);
        self.repeats = true;
        line.is_empty().then_some(())
    }
}

/// Takes so many bytes from the front.
fn take<'a>(rest: &mut &'a [u8], size: usize) -> Option<&'a [u8]> {
    let (front, after) = rest.split_at_checked(size)?;
    *rest = after;
    Some(front)
}

/// Takes the head of one of the two parts of a file, which says how much there is of everything.
fn counts(rest: &mut &[u8]) -> Option<[usize; 6]> {
    let head = take(rest, 44)?.strip_prefix(b"TZif")?;
    let count = |four: &[u8; 4]| u32::from_be_bytes(*four) as usize;
    head[16..].as_chunks().0.iter().map(count).collect::<Vec<_>>().try_into().ok()
}

/// Takes a name such as `CET` or `<+0330>` from the front. It can be empty.
fn name<'a>(rest: &mut &'a str) -> Option<&'a str> {
    let text = *rest;
    let (name, after) = match text.strip_prefix('<') {
        Some(text) => text.split_once('>')?,
        None => text.split_at(text.find(|it: char| !it.is_ascii_alphabetic()).unwrap_or(text.len())),
    };
    *rest = after;
    Some(name)
}

/// Takes a time such as `5`, `-3:30` or `+01:00:00` from the front, in seconds. A rule can have one of up to a week.
fn clock(rest: &mut &str) -> Option<i64> {
    let text = rest.strip_prefix(['+', '-']).unwrap_or(rest);
    let (digits, after) = text.split_at(text.find(|it| !matches!(it, '0'..='9' | ':')).unwrap_or(text.len()));
    let mut seconds = 0;
    for (place, part) in digits.split(':').enumerate() {
        let (most, unit) = *[(167, 3600), (59, 60), (59, 1)].get(place)?;
        seconds += unit * part.parse::<i64>().ok().filter(|number| *number <= most)?;
    }
    let is_back = rest.starts_with('-');
    *rest = after;
    Some(if is_back { -seconds } else { seconds })
}

/// When the clocks change in each year: on this day of the week, in this week of the month, at this second
struct Turn {
    month: i64,
    week: i64,
    day: i64,
    second: i64,
}

/// Takes a change such as `,M3.5.0/3` from the front, which is the last Sunday of March at 3 o'clock.
fn turn(rest: &mut &str) -> Option<Turn> {
    let text = rest.strip_prefix(",M")?;
    let (date, after) = text.split_at(text.find([',', '/']).unwrap_or(text.len()));
    let parts: Vec<i64> = date.split('.').map(|part| part.parse().ok()).collect::<Option<_>>()?;
    let [month @ 1..=12, week @ 1..=5, day @ 0..=6] = parts[..] else { return None };
    *rest = after;
    let second = match rest.strip_prefix('/') {
        Some(after) => {
            *rest = after;
            clock(rest)?
        }
        None => 2 * 3600,
    };
    Some(Turn { month, week, day, second })
}

impl Turn {
    /// The second since 2000 that it is in a year, by the clocks
    fn second(&self, year: i64) -> i64 {
        let first = days_of(year, self.month, 1);
        // Day 1, which is 2 January 2000, was a Sunday.
        let day = first + (self.day + 1 - first).rem_euclid(7) + 7 * (self.week - 1);
        // A fifth week is the last one, also if there are only four.
        let day = if date_of(day).1 == self.month { day } else { day - 7 };
        day * DAY + self.second
    }
}

/// The zones that somebody has named so far, by their names in lower case, with the names that their files have.
static KNOWN: Mutex<BTreeMap<String, (String, &'static Rules)>> = Mutex::new(BTreeMap::new());

/// Where the files are
fn folder() -> PathBuf {
    env::var_os("TZDIR").map_or("/usr/share/zoneinfo".into(), PathBuf::from)
}

/// The name of a file however its letters are written, and what is in it. A name can't lead out of the folder, since no
/// part of it has a dot. It has at most four parts, so a link to a folder above it doesn't make names without an end.
pub fn find(mut path: PathBuf, name: &str) -> Option<(String, Vec<u8>)> {
    let mut found = Vec::new();
    let is_plain = |byte| matches!(byte, b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'_' | b'+' | b'-' | b'/');
    if !name.bytes().all(is_plain) || name.split('/').count() > 4 {
        return None;
    }
    for part in name.split('/') {
        let mut names = fs::read_dir(&path).ok()?.filter_map(|entry| entry.ok()?.file_name().into_string().ok());
        let part = names.find(|other| other.eq_ignore_ascii_case(part))?;
        path.push(&part);
        found.push(part);
    }
    // Anything but a file could make everybody wait who names a zone.
    let is_file = fs::metadata(&path).is_ok_and(|it| it.is_file() && it.len() < LONGEST);
    Some((found.join("/"), is_file.then(|| fs::read(path).ok())??))
}

/// The zone of a file, and its name
fn in_file(name: &str) -> Option<(String, Zone)> {
    let mut known = KNOWN.lock().unwrap_or_else(PoisonError::into_inner);
    let key = name.to_ascii_lowercase();
    if !known.contains_key(&key) {
        let (name, file) = find(folder(), name)?;
        let rules = Box::leak(Box::new(Rules::read(&file)?));
        known.insert(key.clone(), (name, rules));
    }
    known.get(&key).map(|(name, rules)| (name.clone(), Zone::Rules(rules)))
}

/// A zone as POSIX writes it, such as `<+03>-3` or `UTC+5`, where the number says how far it is **behind** UTC. One with
/// a summer time of its own isn't among them.
fn posix(mut text: &str) -> Option<Zone> {
    let own = short(name(&mut text)?);
    let behind = clock(&mut text)?;
    text.is_empty().then_some(Zone::Fixed(-behind, own))
}

/// A POSIX zone such as EST5EDT can specify two offsets even without a zone file.
/// The default daylight offset is one hour ahead of standard time.
pub(super) fn seasonal_offsets(mut text: &str) -> Option<(i64, i64)> {
    if name(&mut text)?.is_empty() {
        return None;
    }
    let standard = -clock(&mut text)?;
    if name(&mut text)?.is_empty() {
        return None;
    }
    let daylight = if text.is_empty() { standard + 3600 } else { -clock(&mut text)? };
    text.is_empty().then_some((standard, daylight))
}

/// Says why nobody finds a zone if the files are missing.
fn explained(error: Error) -> Error {
    let folder = folder();
    if Path::is_dir(&folder) {
        return error;
    }
    let what = format!("LemmaDB reads the rules of time zones from {}, and there is no such folder.", folder.display());
    error.hint(what + " Install tzdata, or name another folder in TZDIR.")
}

/// How far from UTC, without a sign: `05`, `05:30` or `04:56:02`
fn distance(seconds: i64) -> String {
    let seconds = seconds.abs();
    match (seconds / 3600, seconds / 60 % 60, seconds % 60) {
        (hour, 0, 0) => format!("{hour:02}"),
        (hour, minute, 0) => format!("{hour:02}:{minute:02}"),
        (hour, minute, second) => format!("{hour:02}:{minute:02}:{second:02}"),
    }
}

/// The name of a zone that is always so many seconds ahead of UTC, such as `<+05:30>-05:30`
fn fixed_name(ahead: i64) -> String {
    let (sign, other) = if ahead < 0 { ('-', '+') } else { ('+', '-') };
    format!("<{sign}{0}>{other}{0}", distance(ahead))
}

impl Zone {
    /// SET TIME ZONE accepts a fixed offset shorter than a week, in whole seconds.
    pub fn from_interval(span: Interval) -> Result<String, Error> {
        let seconds = span.micros / SECOND;
        let reason = if span.months != 0 {
            "Cannot specify months in time zone interval."
        } else if span.days != 0 {
            "Cannot specify days in time zone interval."
        } else if seconds.abs() >= 7 * DAY {
            "UTC timezone offset is out of range."
        } else {
            return Ok(fixed_name(seconds));
        };
        let value = span.print(Default::default());
        let message = format!("invalid value for parameter \"TimeZone\": \"INTERVAL '{value}'\"");
        Err(Error::new("22023", message).detail(reason))
    }

    /// How many seconds the clocks are ahead of UTC at a moment
    pub fn ahead(self, moment: i64) -> i64 {
        match self {
            Zone::Fixed(ahead, _) => ahead,
            Zone::Rules(rules) => rules.kinds[rules.at(moment.div_euclid(SECOND)).0].0,
        }
    }

    /// What the clocks show at a moment. `infinity` stays what it is, here and below.
    pub fn local(self, moment: i64) -> i64 {
        if TIMESTAMP.is_infinite(moment) { moment } else { moment + self.ahead(moment) * SECOND }
    }

    /// The moment when the clocks show this time. As in PostgreSQL, a time that they skip is one of the time before the
    /// change, and of two that look the same it is the later one.
    pub fn moment(self, local: i64) -> i64 {
        let ahead = match self {
            Zone::Fixed(ahead, _) => ahead,
            Zone::Rules(rules) => {
                let second = local.div_euclid(SECOND);
                // No clock is a whole day away from UTC, and no two changes are as near to each other as that.
                let (now, next) = rules.at(second - DAY);
                let after = next.map(|(from, kind)| (from, rules.kinds[kind].0));
                after.filter(|(from, ahead)| second - ahead >= *from).map_or(rules.kinds[now].0, |(_, ahead)| ahead)
            }
        };
        if TIMESTAMP.is_infinite(local) { local } else { local - ahead * SECOND }
    }

    /// The zone that AT TIME ZONE or a literal names. An abbreviation has the meaning that it has in the zone of the
    /// session at this moment.
    pub fn named(self, name: &str, moment: i64) -> Result<Zone, Error> {
        let own = || match self {
            Zone::Rules(rules) => rules.short(name, moment.div_euclid(SECOND)),
            // In the zone `<+03>-03`, `+03` is 3 hours ahead of UTC, and elsewhere 3 hours behind it.
            Zone::Fixed(ahead, own) => (own[0] != 0 && own.eq_ignore_ascii_case(&short(name))).then_some(ahead),
        };
        let is_in = |names: &str| names.split(' ').any(|other| other.eq_ignore_ascii_case(name));
        let known = || SHORT.iter().find(|(_, names)| is_in(names)).map(|(hours, _)| hours * 3600);
        let zone = own().or_else(known).map(fixed).or_else(|| is_in(UTC).then_some(fixed(0)));
        let zone = zone.or_else(|| Some(in_file(name)?.1)).or_else(|| posix(name));
        zone.ok_or_else(|| explained(Error::new("22023", format!("time zone \"{name}\" not recognized"))))
    }

    /// A time without a date can name a zone only when the offset never changes.
    pub(super) fn needs_date(self) -> bool {
        matches!(self, Zone::Rules(rules) if rules.kinds.iter().any(|kind| kind.0 != rules.kinds[0].0))
    }

    /// The zone by which `date_trunc` cuts. As in PostgreSQL, an abbreviation that has stood for several kinds of time in
    /// the zone of the session means all of that zone here, and not one of them.
    pub fn cutting(self, name: &str, moment: i64) -> Result<Zone, Error> {
        match self {
            Zone::Rules(rules) if rules.has_several(name) => Ok(self),
            _ => self.named(name, moment),
        }
    }

    /// The zone that a setting names, and its name as PostgreSQL shows it. Here a number counts the hours ahead of UTC.
    pub fn setting(value: &str) -> Result<(String, Zone), Error> {
        let wrong = || Error::new("22023", format!("invalid value for parameter \"TimeZone\": \"{value}\""));
        if let Some(name) = UTC.split(' ').find(|name| name.eq_ignore_ascii_case(value)) {
            return Ok((name.to_string(), Zone::Fixed(0, short(name))));
        }
        if let Ok(hours) = value.trim_start().parse::<f64>() {
            let ahead = (hours * 3600.0) as i64;
            if hours.is_nan() || hours.abs() >= 168.0 {
                return Err(wrong().detail("UTC timezone offset is out of range."));
            }
            let name = fixed_name(ahead);
            let zone = posix(&name).unwrap_or(fixed(ahead));
            return Ok((name, zone));
        }
        let shown = |zone| (value.to_ascii_uppercase(), zone);
        in_file(value).or_else(|| posix(value).map(shown)).ok_or_else(|| explained(wrong()))
    }

    pub(super) fn abbreviation(self, moment: i64) -> String {
        match self {
            Zone::Rules(rules) => format!(" {}", rules.kinds[rules.at(moment.div_euclid(SECOND)).0].1),
            Zone::Fixed(_, letters) if letters[0] != 0 => {
                format!(" {}", String::from_utf8_lossy(&letters).trim_end_matches(char::from(0)))
            }
            Zone::Fixed(0, _) => " UTC".into(),
            _ => self.shown(moment),
        }
    }

    /// How far the clocks are ahead of UTC at a moment, as it stands behind a time: `+02` or `-04:56:02`
    pub fn shown(self, moment: i64) -> String {
        let ahead = self.ahead(moment);
        format!("{}{}", if ahead < 0 { '-' } else { '+' }, distance(ahead))
    }
}
