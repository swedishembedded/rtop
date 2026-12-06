// Copyright (c) 2026 Martin Schröder <info@swedishembedded.com>
//
// SPDX-License-Identifier: Apache-2.0
//
// Swedish Embedded AB implements solutions for understanding and recovering
// overloaded Linux systems for its clients. If your team needs expertise in
// Linux observability tooling then you can procure our services by sending
// an email to info@swedishembedded.com.

//! `rtop`: interactive TUI by default, `rtop --stats` for a YAML/JSON
//! snapshot of the whole telemetry graph.

use std::io::{self, BufWriter, Write};
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;

mod tui;

use clap::Parser;
use rtop_collectors::demo::DemoMachine;
use rtop_collectors::{Collector, Env, Subscriptions};
use rtop_core::{Clock, CollectorState, MonotonicClock, units};

#[derive(Debug, Parser)]
#[command(name = "rtop", version, about = "Real-time Linux telemetry graph and process manager", long_about = None)]
struct Cli {
    /// Print the complete accessible telemetry graph as YAML and exit.
    #[arg(long, group = "document")]
    stats: bool,
    /// Print what every resource can measure and why anything is missing,
    /// plus interfaces nothing collects yet, as YAML and exit.
    #[arg(long, group = "document")]
    capabilities: bool,
    /// With --stats or --capabilities: emit JSON instead of YAML.
    #[arg(long, requires = "document")]
    json: bool,
    /// Rate measurement window for --stats (e.g. 500ms, 2s).
    #[arg(long, default_value = "1s", value_parser = parse_duration)]
    interval: Duration,
    /// Upper bound on --stats collection time.
    #[arg(long, default_value = "10s", value_parser = parse_duration)]
    timeout: Duration,
    /// With --stats: exit with status 2 when any collector did not deliver.
    #[arg(long, requires = "stats")]
    strict: bool,
    /// Observe the built-in simulated demo machine instead of this system.
    #[arg(long, conflicts_with = "sysroot")]
    demo: bool,
    /// Observe a captured procfs/sysfs tree rooted at DIR (read-only, no actions).
    #[arg(long, value_name = "DIR")]
    sysroot: Option<std::path::PathBuf>,
    /// Do not capture the mouse (keyboard only; lets the terminal select text).
    #[arg(long)]
    no_mouse: bool,
    /// Monitoring only: disable every process and container action
    /// (overrides --manage-containers).
    #[arg(long)]
    read_only: bool,
    /// Allow starting, stopping, restarting, pausing, killing and removing
    /// this host's Docker containers from the interface (off by default).
    #[arg(long, conflicts_with_all = ["stats", "capabilities", "sysroot", "agent"])]
    manage_containers: bool,
    /// A Docker Compose file whose project may be brought up, pulled, built
    /// and taken down from the interface (with --manage-containers; may be
    /// given more than once). Only files named here are ever run.
    #[arg(long, value_name = "FILE", requires = "manage_containers")]
    compose_file: Vec<std::path::PathBuf>,
    /// Inside a Slurm job, do not start agents on the job's other nodes.
    #[arg(long)]
    no_cluster: bool,
    /// Command words that run rtop on another node inside srun, e.g.
    /// "apptainer exec --nv image.sif" when rtop lives in a container.
    #[arg(long, value_name = "WORDS")]
    cluster_wrapper: Option<String>,
    /// Stream this node's host and GPU telemetry as one JSON line per
    /// --interval on stdout until stdin closes (started by rtop itself on
    /// the other nodes of a Slurm job).
    #[arg(long, hide = true, conflicts_with_all = ["stats", "capabilities", "demo", "sysroot"])]
    agent: bool,
}

/// Process actions on the simulated machine: terminating signals remove the
/// process, as if it exited.
#[derive(Debug)]
struct DemoController(DemoMachine);

impl rtop_actions::ProcessController for DemoController {
    fn signal(&self, target: rtop_core::ProcessIdentity, signal: i32) -> rtop_actions::Outcome {
        if self.0.identity(target.pid) != Some(target) {
            return rtop_actions::Outcome::Gone;
        }
        let name = rtop_linux::sys::signals()
            .into_iter()
            .find(|s| s.number == signal)
            .map_or("", |s| s.name);
        match name {
            "SIGKILL" | "SIGTERM" | "SIGINT" | "SIGQUIT" => {
                self.0.kill(target.pid);
                rtop_actions::Outcome::Exited
            }
            _ => rtop_actions::Outcome::Delivered,
        }
    }
}

/// Kernel access, action controller, whether actions are enabled, and the
/// simulated clock tick (demo only) for an interactive session.
type Observed = (
    Arc<dyn rtop_linux::KernelFs>,
    Box<dyn rtop_actions::ProcessController>,
    bool,
    Option<Box<dyn Fn() + Send>>,
);

fn interactive(cli: &Cli) -> ExitCode {
    use std::io::IsTerminal;
    // A file that does not resolve is reported before anything else starts.
    let compose = match compose_projects(cli, cli.demo) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("rtop: {e}");
            return ExitCode::FAILURE;
        }
    };
    if !io::stdout().is_terminal() || !io::stdin().is_terminal() {
        eprintln!(
            "rtop: the interactive interface needs a terminal; use `rtop --stats` for YAML output"
        );
        return ExitCode::FAILURE;
    }
    let subscriptions = Arc::new(Subscriptions::default());
    let named: Vec<String> = compose.0.iter().map(|p| p.name.clone()).collect();
    let t = target(cli, subscriptions.clone(), named);
    let (fs, controller, enabled, tick): Observed = match (&t.demo, &cli.sysroot) {
        (Some(m), _) => {
            let m2 = m.clone();
            (
                m.fs(),
                Box::new(DemoController(m.clone())),
                !cli.read_only,
                Some(Box::new(move || m2.advance(1.0))),
            )
        }
        (None, Some(root)) => (
            Arc::new(rtop_linux::RealKernelFs::rooted(root)),
            Box::new(rtop_actions::DisabledController(
                "observing a captured system tree".into(),
            )),
            false,
            None,
        ),
        (None, None) => {
            let pidfd = rtop_actions::pidfd_supported();
            let controller: Box<dyn rtop_actions::ProcessController> = if cli.read_only {
                Box::new(rtop_actions::DisabledController(
                    "rtop was started with --read-only".into(),
                ))
            } else if pidfd {
                Box::new(rtop_actions::PidfdController::new(
                    rtop_linux::RealKernelFs::live(),
                ))
            } else {
                Box::new(rtop_actions::DisabledController(
                    "this kernel lacks pidfd (Linux 5.3+), so actions could hit a recycled PID"
                        .into(),
                ))
            };
            (
                Arc::new(rtop_linux::RealKernelFs::live()),
                controller,
                pidfd && !cli.read_only,
                None,
            )
        }
    };
    let session = tui::Session {
        collectors: t.collectors,
        subscriptions,
        fs,
        clock_ticks: if t.demo.is_some() || cli.sysroot.is_some() {
            100
        } else {
            rtop_linux::sys::clock_ticks()
        },
        controller,
        actions_enabled: enabled,
        workloads: workloads(cli, t.demo.as_ref()),
        docker: t.docker.clone(),
        shell: shell_endpoint(cli, t.demo.is_some()),
        compose,
        manage_containers: cli.manage_containers && !cli.read_only,
        mouse: !cli.no_mouse,
        tick,
    };
    match tui::run(session) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("rtop: terminal error: {e}");
            ExitCode::FAILURE
        }
    }
}

/// Who carries out container actions: nobody unless asked for with
/// --manage-containers; on the live system the daemon DOCKER_HOST names,
/// on the demo machine its simulated engine.
fn workloads(cli: &Cli, demo: Option<&DemoMachine>) -> Box<dyn rtop_actions::WorkloadController> {
    use rtop_actions::{DisabledWorkloads, DockerWorkloads};
    use rtop_linux::docker::{DockerClient, Endpoint};
    let refuse = |why: &str| Box::new(DisabledWorkloads(why.into())) as Box<_>;
    if !cli.manage_containers || cli.read_only {
        return refuse("container management is off (start rtop with --manage-containers)");
    }
    // The demo machine's engine acts on its simulated containers only.
    if let Some(m) = demo {
        let engine = m.docker();
        return Box::new(DockerWorkloads::new(engine.clone(), engine));
    }
    match Endpoint::from_docker_host(std::env::var("DOCKER_HOST").ok().as_deref()) {
        Ok(e) => {
            let client = Arc::new(DockerClient::new(e));
            Box::new(DockerWorkloads::new(client.clone(), client))
        }
        Err(why) => refuse(&why),
    }
}

/// Where shells in containers open: the daemon DOCKER_HOST names, only on
/// the live system and with --manage-containers.
fn shell_endpoint(cli: &Cli, demo: bool) -> Option<rtop_linux::docker::Endpoint> {
    let allowed = cli.manage_containers && !cli.read_only && !demo;
    let host = std::env::var("DOCKER_HOST").ok();
    allowed.then(|| rtop_linux::docker::Endpoint::from_docker_host(host.as_deref()).ok())?
}

/// The Compose projects of the files named with --compose-file, resolved
/// by Compose itself; a file that does not resolve stops rtop with why.
fn compose_projects(
    cli: &Cli,
    demo: bool,
) -> Result<
    (
        Vec<rtop_actions::ComposeProject>,
        Box<dyn rtop_actions::ComposeController>,
    ),
    String,
> {
    let refuse = |why: &str| {
        Box::new(rtop_actions::NoCompose(why.into())) as Box<dyn rtop_actions::ComposeController>
    };
    if cli.compose_file.is_empty() || cli.read_only || demo {
        return Ok((Vec::new(), refuse("no --compose-file names a project")));
    }
    let host = std::env::var("DOCKER_HOST").ok();
    let endpoint = rtop_linux::docker::Endpoint::from_docker_host(host.as_deref())?;
    let compose = rtop_actions::DockerCompose::new(endpoint);
    let projects = cli
        .compose_file
        .iter()
        .map(|f| rtop_linux::docker::ComposeFile::new(f).and_then(|file| compose.resolve(file)))
        .collect::<Result<Vec<_>, String>>()?;
    Ok((projects, Box::new(compose)))
}

fn parse_duration(s: &str) -> Result<Duration, String> {
    units::parse_duration_secs(s)
        .filter(|v| *v > 0.0 && *v <= 3600.0)
        .map(Duration::from_secs_f64)
        .ok_or_else(|| format!("invalid duration '{s}' (use e.g. 500ms, 2s, 1m)"))
}

/// The observed system and the collectors watching it.
struct Target {
    collectors: Vec<Box<dyn Collector>>,
    demo: Option<DemoMachine>,
    /// The observed system, for what is read outside the collectors.
    fs: Arc<dyn rtop_linux::KernelFs>,
    /// Its Docker daemon, for container logs.
    docker: Option<Arc<dyn rtop_linux::docker::DockerRead>>,
}

/// `compose` names the projects whose files the operator named.
fn target(cli: &Cli, subscriptions: Arc<Subscriptions>, compose: Vec<String>) -> Target {
    if cli.demo {
        let m = DemoMachine::new();
        let env = m.env(subscriptions);
        return Target {
            collectors: m.collectors(&env),
            demo: Some(m),
            docker: env.docker.ok(),
            fs: env.fs,
        };
    }
    let env = match &cli.sysroot {
        Some(root) => Env::simulated(
            Arc::new(rtop_linux::RealKernelFs::rooted(root)),
            subscriptions,
        ),
        None => {
            let mut env = Env::live(subscriptions);
            env.compose_projects = compose;
            if !cli.no_cluster
                && let Ok(exe) = std::env::current_exe()
            {
                env.cluster = Arc::new(rtop_collectors::cluster::SlurmCli {
                    exe,
                    wrapper: cli
                        .cluster_wrapper
                        .as_deref()
                        .unwrap_or_default()
                        .split_whitespace()
                        .map(str::to_owned)
                        .collect(),
                    interval: cli.interval,
                });
            }
            env
        }
    };
    Target {
        collectors: rtop_collectors::all(&env),
        demo: None,
        docker: env.docker.ok(),
        fs: env.fs,
    }
}

fn stats(cli: &Cli) -> ExitCode {
    let t = target(cli, Subscriptions::all(), Vec::new());
    // The demo machine advances one second between the rounds, on its own
    // clock, so its document is the same on every run.
    let demo = t.demo.clone();
    let clock: Arc<dyn Clock> = match &demo {
        Some(m) => Arc::new(m.clock()),
        None => Arc::new(MonotonicClock::new()),
    };
    let graph = rtop_runtime::snapshot(t.collectors, clock, cli.interval, cli.timeout, move || {
        if let Some(m) = demo {
            m.advance(1.0);
        }
    });
    let doc = if cli.capabilities {
        rtop_export::capabilities(
            &graph,
            &|key| rtop_collectors::metrics::describe(key).map(|m| m.description),
            &rtop_collectors::inventory::uncollected(t.fs.as_ref()),
        )
    } else {
        rtop_export::document(
            &graph,
            rtop_export::ExportOptions {
                sample_window_ms: cli.interval.as_millis() as u64,
            },
        )
    };
    let stdout = io::stdout();
    let mut out = BufWriter::new(stdout.lock());
    let written = if cli.json {
        rtop_export::write_json(&mut out, &doc, 0).and_then(|_| out.write_all(b"\n"))
    } else {
        rtop_export::write_yaml(&mut out, &doc)
    }
    .and_then(|_| out.flush());
    match written {
        Ok(()) => {}
        // `rtop --stats | head` closing the pipe early is not an error.
        Err(e) if e.kind() == io::ErrorKind::BrokenPipe => return ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("rtop: writing output: {e}");
            return ExitCode::FAILURE;
        }
    }
    let incomplete: Vec<_> = graph
        .collectors()
        .filter(|(_, s)| {
            !matches!(
                s.state,
                CollectorState::Available | CollectorState::Degraded
            )
        })
        .map(|(id, _)| id.as_str())
        .collect();
    if cli.strict && !incomplete.is_empty() {
        eprintln!("rtop: incomplete collection: {}", incomplete.join(", "));
        return ExitCode::from(2);
    }
    ExitCode::SUCCESS
}

/// `rtop --agent`: this node's host and GPU telemetry, one JSON line per
/// interval, for the rtop that started it through srun.
fn agent(cli: &Cli) -> ExitCode {
    use rtop_runtime::Runtime;
    // The parent closing our stdin (or exiting) ends the agent.
    std::thread::spawn(|| {
        let _ = io::copy(&mut io::stdin().lock(), &mut io::sink());
        std::process::exit(0);
    });
    let subscriptions = Subscriptions::all();
    let env = Env::live(subscriptions);
    let mut rt = Runtime::start(
        rtop_collectors::agent(&env),
        Arc::new(MonotonicClock::new()),
    );
    let mut graph = rtop_core::SystemGraph::default();
    let host = std::fs::read_to_string("/proc/sys/kernel/hostname")
        .map(|h| h.trim().to_owned())
        .unwrap_or_default();
    let interval = cli.interval.max(Duration::from_millis(100));
    let mut next = std::time::Instant::now() + interval;
    let stdout = io::stdout();
    loop {
        rt.dispatch(&mut graph);
        let left = next.saturating_duration_since(std::time::Instant::now());
        let wait = rt.next_deadline().min(left).max(Duration::from_millis(5));
        if let Ok(c) = rt.completions().recv_timeout(wait) {
            rt.complete(c, &mut graph);
        }
        if std::time::Instant::now() >= next {
            next += interval;
            let mut out = stdout.lock();
            if let Err(e) = rtop_collectors::cluster::write_report(&mut out, &graph, &host) {
                if e.kind() == io::ErrorKind::BrokenPipe {
                    return ExitCode::SUCCESS;
                }
                eprintln!("rtop --agent: {e}");
                return ExitCode::FAILURE;
            }
        }
    }
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    if cli.agent {
        return agent(&cli);
    }
    if cli.stats || cli.capabilities {
        return stats(&cli);
    }
    interactive(&cli)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rtop_actions::{Outcome, ProcessController};
    use rtop_core::ProcessIdentity;
    use rtop_linux::KernelFs;

    #[test]
    fn durations_are_positive_and_at_most_an_hour() {
        assert_eq!(parse_duration("500ms"), Ok(Duration::from_millis(500)));
        assert_eq!(parse_duration("1h"), Ok(Duration::from_secs(3600)));
        for refused in ["0s", "3601s", "2h", "forever", ""] {
            assert!(parse_duration(refused).is_err(), "{refused:?}");
        }
    }

    fn demo_target() -> (DemoController, ProcessIdentity) {
        let machine = DemoMachine::new();
        let pid = machine
            .fs()
            .read_dir("/proc")
            .unwrap()
            .iter()
            .find_map(|e| e.parse::<u32>().ok())
            .expect("the demo machine has processes");
        let identity = machine.identity(pid).unwrap();
        (DemoController(machine), identity)
    }

    #[test]
    fn a_demo_process_that_is_gone_or_replaced_is_never_signalled() {
        let (controller, target) = demo_target();
        let stale = ProcessIdentity {
            start_time_ticks: target.start_time_ticks + 1,
            ..target
        };
        assert_eq!(controller.signal(stale, libc::SIGKILL), Outcome::Gone);
        assert!(controller.0.identity(target.pid).is_some(), "left alone");
        assert_eq!(controller.signal(target, libc::SIGTERM), Outcome::Exited);
        assert_eq!(controller.signal(target, libc::SIGTERM), Outcome::Gone);
    }

    #[test]
    fn only_terminating_signals_remove_a_demo_process() {
        let (controller, target) = demo_target();
        assert_eq!(controller.signal(target, libc::SIGSTOP), Outcome::Delivered);
        assert!(controller.0.identity(target.pid).is_some());
        assert_eq!(controller.signal(target, libc::SIGKILL), Outcome::Exited);
        assert!(controller.0.identity(target.pid).is_none());
    }
}
