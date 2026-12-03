//! Recipe records: what makes send us, through our snippet, as they start
//! each recipe.

use super::syscalls::Sys;
use super::tracee::read_cstr_max;
use super::{Pending, Tracer};
use crate::event::{Event, Recipe};

impl Tracer<'_> {
    /// If a stat call failed on a path under our snippet, it was a make
    /// sending us a recipe record.
    pub(super) fn recipe_record(&mut self, pid: libc::pid_t, pending: &Pending) {
        let addr = match pending.sys {
            Sys::Read0 { .. } => pending.args[0],
            Sys::ReadAt { .. } => pending.args[1],
            _ => return,
        };
        if let Some(path) = read_cstr_max(pid, addr, MAX_RECORD)
            && let Some(record) = path.strip_prefix(self.records.as_slice())
        {
            self.add_record(pid, record);
        }
    }

    fn add_record(&mut self, pid: libc::pid_t, record: &[u8]) {
        let Some(id) = self.procs.get(&pid).map(|p| p.id) else {
            return;
        };
        if !self.seen_records.insert((id, record.into())) {
            return;
        }
        if let Some(recipe) = decode_record(id, record) {
            self.events.push(Event::Recipe(Box::new(recipe)));
        }
    }
}

/// The longest recipe record we'll read.
const MAX_RECORD: usize = 64 << 20;

/// Decode a recipe record from make process `pid`: the target, `$*`, `$^`
/// and `$|`, each followed by a newline, with spaces and other special
/// characters percent-encoded.
fn decode_record(pid: u64, record: &[u8]) -> Option<Recipe> {
    let mut decoded = Vec::with_capacity(record.len());
    let mut bytes = record.iter();
    while let Some(&b) = bytes.next() {
        if b == b'%' {
            let hex = [*bytes.next()?, *bytes.next()?];
            decoded.push(u8::from_str_radix(std::str::from_utf8(&hex).ok()?, 16).ok()?);
        } else {
            decoded.push(b);
        }
    }
    let decoded = String::from_utf8_lossy(&decoded);
    let fields: Vec<&str> = decoded.split('\n').collect();
    let [target, stem, prereqs, order_only, ""] = fields[..] else {
        return None;
    };
    let words = |s: &str| {
        s.split(' ')
            .filter(|w| !w.is_empty())
            .map(str::to_owned)
            .collect()
    };
    Some(Recipe {
        pid,
        target: target.to_owned(),
        stem: stem.to_owned(),
        prereqs: words(prereqs),
        order_only: words(order_only),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn records() {
        let recipe = decode_record(
            7,
            b"a%20b.o%0Aa%20b%0Ax,y%25%20%5Bz%5D%2A%3F%5C%20c%0Agen/%0A",
        )
        .unwrap();
        assert_eq!(recipe.pid, 7);
        assert_eq!(recipe.target, "a b.o");
        assert_eq!(recipe.stem, "a b");
        assert_eq!(recipe.prereqs, ["x,y%", "[z]*?\\", "c"]);
        assert_eq!(recipe.order_only, ["gen/"]);
        // Missing the final newline: cut short.
        assert!(decode_record(1, b"a%0A%0A%0Agen").is_none());
        assert!(decode_record(1, b"a%0A%0A%0A%0A%2").is_none());
    }
}
