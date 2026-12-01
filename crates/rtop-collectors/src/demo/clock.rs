// Copyright (c) 2026 Martin Schröder <info@swedishembedded.com>
//
// SPDX-License-Identifier: Apache-2.0

//! The demo machine's own time: it moves only when the machine advances, so
//! rates measured on it are exact and a snapshot of it is reproducible.

use std::sync::{Arc, Mutex};

use rtop_core::{Clock, Timestamp};

use super::{DemoMachine, State};

#[derive(Debug)]
struct DemoClock(Arc<Mutex<State>>);

impl Clock for DemoClock {
    /// One second at the start, so no reading is `Timestamp::ZERO` ("never").
    fn now(&self) -> Timestamp {
        let t = self.0.lock().unwrap_or_else(|p| p.into_inner()).t;
        Timestamp::from_millis(1000 + (t * 1000.0) as u64)
    }
}

impl DemoMachine {
    /// A clock that advances with [`DemoMachine::advance`].
    pub fn clock(&self) -> impl Clock + 'static {
        DemoClock(self.state.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_clock_moves_with_the_machine_only() {
        let m = DemoMachine::new();
        let c = m.clock();
        assert_eq!(c.now(), Timestamp::from_millis(1000));
        assert_eq!(c.now(), Timestamp::from_millis(1000));
        m.advance(1.0);
        m.advance(0.5);
        assert_eq!(c.now(), Timestamp::from_millis(2500));
    }
}
