// Copyright (c) 2026 Martin Schröder <info@swedishembedded.com>
//
// SPDX-License-Identifier: Apache-2.0

//! The recorder injected into each crate root of the instrumented copy. It
//! exists only there; production builds never contain it.

/// Module source appended to every crate root (`lib.rs`, `main.rs`).
///
/// Each evaluation of a decision builds one vector: which conditions were
/// evaluated, their values and the outcome. A vector new to the process is
/// appended, once, to `$RTOP_MCDC_DIR/<pid>.<crate>.tsv` as
/// `id \t evaluated \t values \t outcome`, in one write. Each crate has its
/// own recorder, hence its own file. Without the variable nothing is
/// recorded; child processes inherit it and record their own files.
///
/// Recording must not be observable: it may lock, allocate and write, so it
/// restores `errno`, which code reads after the decision that checked a
/// failed call (`if r < 0 { Err(last_os_error()) }`).
pub const RUNTIME: &str = r#"
#[doc(hidden)]
#[allow(dead_code, clippy::all, missing_debug_implementations)]
pub mod __mcdc {
    use std::collections::HashSet;
    use std::io::Write;
    use std::sync::Mutex;

    pub struct Eval {
        id: &'static str,
        evaluated: u64,
        values: u64,
    }

    impl Eval {
        #[inline]
        pub fn new(id: &'static str) -> Eval {
            Eval { id, evaluated: 0, values: 0 }
        }

        /// Records condition `i` as evaluated to `v` and passes `v` on.
        #[inline]
        pub fn c(&mut self, i: u32, v: bool) -> bool {
            self.evaluated |= 1 << i;
            if v {
                self.values |= 1 << i;
            }
            v
        }

        /// Pattern condition `i` matched (evaluated only after it did).
        #[inline]
        pub fn hit(&mut self, i: u32) -> bool {
            self.c(i, true)
        }

        /// Records the vector with its outcome and passes the outcome on.
        pub fn done(&mut self, outcome: bool) -> bool {
            record(self.id, self.evaluated, self.values, outcome);
            outcome
        }
    }

    type Vector = (&'static str, u64, u64, bool);
    static SEEN: Mutex<Option<HashSet<Vector>>> = Mutex::new(None);

    unsafe extern "C" {
        fn __errno_location() -> *mut i32;
    }

    fn record(id: &'static str, evaluated: u64, values: u64, outcome: bool) {
        // SAFETY: the calling thread's errno, valid for its lifetime.
        let errno = unsafe { *__errno_location() };
        write(id, evaluated, values, outcome);
        // SAFETY: as above.
        unsafe { *__errno_location() = errno };
    }

    fn write(id: &'static str, evaluated: u64, values: u64, outcome: bool) {
        let Some(dir) = std::env::var_os("RTOP_MCDC_DIR") else {
            return;
        };
        let mut seen = SEEN.lock().unwrap_or_else(|e| e.into_inner());
        if !seen.get_or_insert_with(HashSet::new).insert((id, evaluated, values, outcome)) {
            return;
        }
        let name = format!("{}.{}.tsv", std::process::id(), module_path!().replace("::", "."));
        let line = format!("{id}\t{evaluated}\t{values}\t{}\n", outcome as u8);
        let path = std::path::Path::new(&dir).join(name);
        if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
            let _ = f.write_all(line.as_bytes());
        }
    }
}
"#;
