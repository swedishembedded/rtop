// Copyright (c) 2026 Martin Schröder <info@swedishembedded.com>
//
// SPDX-License-Identifier: Apache-2.0
//
// Swedish Embedded AB implements solutions for specifying terminal
// application behaviour as executable, replayable scenarios for its clients.
// If your team needs expertise in specification-driven testing of state
// machines then you can procure our services by sending an email to
// info@swedishembedded.com.

//! Behaviour of the reducer and its helpers, one module per concern, over
//! hand-built graphs and scripted sessions.

mod actions;
mod commands;
mod filter;
mod insight;
mod model;
mod mouse;
mod navigation;
mod project;
mod support;
mod workload_actions;
