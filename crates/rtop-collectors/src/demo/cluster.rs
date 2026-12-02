// Copyright (c) 2026 Martin Schröder <info@swedishembedded.com>
//
// SPDX-License-Identifier: Apache-2.0

//! The demo machine's Slurm job. Its agents report in step with the
//! machine: each step of [`super::DemoMachine::advance`] ends once every
//! agent has delivered its report for it, so what the cluster collector sees
//! at each sample never depends on thread scheduling.

use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use super::{GIB, State};

/// The steps of the demo machine, as its agents follow them.
#[derive(Debug, Default)]
pub(super) struct Lockstep {
    steps: Mutex<Steps>,
    changed: Condvar,
}

#[derive(Debug, Default)]
struct Steps {
    generation: u64,
    agents: usize,
    /// Agents waiting with their report for this generation delivered.
    parked: usize,
}

impl Lockstep {
    fn lock(&self) -> MutexGuard<'_, Steps> {
        self.steps.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Registers an agent; the step it starts at.
    fn join(&self) -> u64 {
        let mut s = self.lock();
        s.agents += 1;
        s.generation
    }

    fn leave(&self) {
        self.lock().agents -= 1;
        self.changed.notify_all();
    }

    /// Waits until the machine moves past the step `seen`, which the agent
    /// has delivered; false once the machine no longer exists.
    fn park(&self, seen: &mut u64, alive: impl Fn() -> bool) -> bool {
        let mut s = self.lock();
        if s.generation == *seen {
            s.parked += 1;
            self.changed.notify_all();
        }
        while s.generation == *seen {
            if !alive() {
                s.parked -= 1;
                return false;
            }
            s = self
                .changed
                .wait_timeout(s, Duration::from_millis(100))
                .unwrap_or_else(|p| p.into_inner())
                .0;
        }
        *seen = s.generation;
        true
    }

    /// Starts the next step and waits until every agent (bounded to thirty
    /// seconds, against a stuck one) has delivered its report for it.
    pub(super) fn advance(&self) {
        let mut s = self.lock();
        s.generation += 1;
        s.parked = 0;
        self.changed.notify_all();
        let deadline = Instant::now() + Duration::from_secs(30);
        while s.parked < s.agents {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                break;
            }
            s = self
                .changed
                .wait_timeout(s, left)
                .unwrap_or_else(|p| p.into_inner())
                .0;
        }
    }
}

/// The demo machine's Slurm job: itself and two GPU nodes, whose agents
/// stream four demo accelerators each and Slingshot traffic.
#[derive(Debug)]
pub struct DemoCluster {
    pub(super) state: Arc<Mutex<State>>,
    pub(super) steps: Arc<Lockstep>,
}

const DEMO_GPU_NODES: [&str; 2] = ["demo-gpu1", "demo-gpu2"];

const DEMO_NODES: &str = "\
NodeName=demo-host CPUTot=16 CPUAlloc=8 CPULoad=4.02 Gres=gpu:demo:1 RealMemory=31744 AllocMem=16384 FreeMem=15700 State=MIXED Partitions=gpu AllocTRES=cpu=8,mem=16G,gres/gpu=1
NodeName=demo-gpu1 CPUTot=288 CPUAlloc=288 CPULoad=61.30 Gres=gpu:demo:4(S:0-3) RealMemory=485854 AllocMem=420192 FreeMem=150123 State=ALLOCATED Partitions=gpu AllocTRES=cpu=288,mem=420192M,gres/gpu=4
NodeName=demo-gpu2 CPUTot=288 CPUAlloc=288 CPULoad=58.75 Gres=gpu:demo:4(S:0-3) RealMemory=485854 AllocMem=420192 FreeMem=162410 State=ALLOCATED Partitions=gpu AllocTRES=cpu=288,mem=420192M,gres/gpu=4
";

impl crate::cluster::ClusterSource for DemoCluster {
    fn job(&self) -> Result<String, String> {
        Ok("4242".into())
    }

    fn scontrol(&self, args: &[&str]) -> Result<String, String> {
        match args {
            ["show", "job", ..] => {
                Ok("JobId=4242 JobName=train NodeList=demo-host,demo-gpu[1-2]".into())
            }
            ["show", "node", ..] => Ok(DEMO_NODES.into()),
            _ => Err("unsupported scontrol call in the demo".into()),
        }
    }

    fn launch(
        &self,
        _job: &str,
        node: &str,
        _gpus: u64,
    ) -> Result<crate::cluster::AgentProcess, String> {
        let n = DEMO_GPU_NODES
            .iter()
            .position(|d| *d == node)
            .ok_or_else(|| format!("srun: error: invalid node name {node}"))?;
        Ok(crate::cluster::AgentProcess {
            lines: Box::new(std::io::BufReader::new(DemoAgent {
                state: Arc::downgrade(&self.state),
                node: n,
                lines: 0,
                pending: Vec::new(),
                seen: self.steps.join(),
                steps: self.steps.clone(),
            })),
            child: None,
            errors: None,
        })
    }
}

/// An agent of a demo GPU node: one report per line, the first two at once
/// (so rates are ready), then one per step of the demo machine while it
/// exists.
struct DemoAgent {
    state: std::sync::Weak<Mutex<State>>,
    node: usize,
    lines: u64,
    pending: Vec<u8>,
    /// The machine's step this agent last reported for.
    seen: u64,
    steps: Arc<Lockstep>,
}

impl Drop for DemoAgent {
    fn drop(&mut self) {
        self.steps.leave();
    }
}

impl DemoAgent {
    fn report(&self, t: f64) -> String {
        use rtop_core::{
            CollectorId, EntityId, EntityKind, GraphPatch, Metric, NodeUpdate, Timestamp,
        };
        let n = self.node as f64;
        let wave = |f: f64, ph: f64| (t * f + ph + n * 1.7).sin();
        let mut g = rtop_core::SystemGraph::default();
        let mut p = GraphPatch::new(CollectorId("demo-agent"), 1, Timestamp::from_millis(1));
        p.node(
            NodeUpdate::new(EntityKind::Host, EntityId::host())
                .metric(
                    "cpu_usage_percent",
                    Metric::f64(21.0 + 6.0 * wave(0.3, 0.0)),
                )
                .metric("load_1", Metric::f64(60.0 + 3.0 * wave(0.1, 0.0)))
                .metric("memory_total_bytes", Metric::u64(474 * GIB))
                .metric(
                    "memory_used_bytes",
                    Metric::u64((301 + 12 * self.node as u64) * GIB),
                )
                .metric(
                    "fabric_rx_bytes_per_second",
                    Metric::f64(18.2e9 + 2.1e9 * wave(0.6, 0.0)),
                )
                .metric(
                    "fabric_tx_bytes_per_second",
                    Metric::f64(17.6e9 + 2.0e9 * wave(0.6, 1.0)),
                ),
        );
        for i in 0..4u32 {
            let k = f64::from(i);
            let busy = (88.0 + 10.0 * wave(0.5, k)).clamp(0.0, 100.0).round();
            p.node(
                NodeUpdate::new(
                    EntityKind::Gpu,
                    EntityId::new(EntityKind::Gpu, format!("000{i}:01:00.0")),
                )
                .text("name", "Demo Accelerator 96GB")
                .attr("vendor", "NVIDIA")
                .attr("class", "gpu")
                .attr("driver", "nvidia")
                .attr("provider", "nvml")
                .attr("index", i)
                .attr("architecture", "Hopper")
                .attr("performance_state", "P0")
                .attr("clock_event_reasons", "sw_power_cap")
                .attr("ecc_mode", true)
                .metric("gpu_usage_percent", Metric::f64(busy))
                .metric("memory_busy_percent", Metric::f64((busy * 0.4).round()))
                .metric("vram_total_bytes", Metric::u64(96 * GIB))
                .metric(
                    "vram_used_bytes",
                    Metric::u64((71 + 3 * u64::from(i)) * GIB),
                )
                .metric(
                    "temperature_celsius",
                    Metric::f64((52.0 + 3.0 * wave(0.2, k)).round()),
                )
                .metric("temperature_slowdown_celsius", Metric::f64(89.0))
                .metric(
                    "power_w",
                    Metric::f64((480.0 + 40.0 * wave(0.4, k)).round()),
                )
                .metric("power_limit_w", Metric::f64(700.0))
                .metric("frequency_mhz", Metric::f64(1755.0))
                .metric("frequency_max_mhz", Metric::f64(1980.0))
                .metric("nvlink_links", Metric::u64(18))
                .metric("nvlink_links_active", Metric::u64(18))
                .metric(
                    "nvlink_tx_bytes_per_second",
                    Metric::f64(112e9 + 9e9 * wave(0.7, k)),
                )
                .metric(
                    "nvlink_rx_bytes_per_second",
                    Metric::f64(109e9 + 9e9 * wave(0.7, k + 1.0)),
                ),
            );
        }
        g.apply(p);
        crate::cluster::encode_report(&g, DEMO_GPU_NODES[self.node]) + "\n"
    }
}

impl std::io::Read for DemoAgent {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if self.pending.is_empty() {
            // The previous report is delivered: wait for the next step. The
            // stream ends with the demo machine.
            let alive = || self.state.strong_count() > 0;
            if self.lines >= 2 && !self.steps.park(&mut self.seen, alive) {
                return Ok(0);
            }
            let Some(state) = self.state.upgrade() else {
                return Ok(0);
            };
            let t = state.lock().unwrap_or_else(|p| p.into_inner()).t;
            drop(state);
            self.lines += 1;
            self.pending = self.report(t).into_bytes();
        }
        let n = buf.len().min(self.pending.len());
        buf[..n].copy_from_slice(&self.pending[..n]);
        self.pending.drain(..n);
        Ok(n)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::demo::DemoMachine;
    use std::io::Read;

    #[test]
    fn an_agent_that_missed_no_step_does_not_wait_for_the_next() {
        let steps = Lockstep::default();
        steps.advance();
        let mut seen = 0;
        assert!(steps.park(&mut seen, || true));
        assert_eq!(seen, 1);
        // It was already behind the machine, so it never counted as parked.
        assert_eq!(steps.lock().parked, 0);
    }

    #[test]
    fn a_report_is_delivered_whole_across_short_reads() {
        let m = DemoMachine::new();
        let steps = Arc::new(Lockstep::default());
        let mut agent = DemoAgent {
            state: Arc::downgrade(&m.state),
            node: 0,
            lines: 0,
            pending: Vec::new(),
            seen: steps.join(),
            steps,
        };
        let mut line = Vec::new();
        let mut chunk = [0u8; 16];
        while line.last() != Some(&b'\n') {
            let n = agent.read(&mut chunk).unwrap();
            assert!(n > 0 && n <= chunk.len());
            line.extend_from_slice(&chunk[..n]);
        }
        let report = crate::cluster::decode_report(std::str::from_utf8(&line).unwrap()).unwrap();
        assert_eq!(report.host, "demo-gpu1");
        assert_eq!(report.nodes.len(), 5);
    }
}
