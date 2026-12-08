//! `solana-test-validator` lifecycle with the escrow program and mpl-core preloaded.

use std::{
    fs::File,
    net::TcpListener,
    path::{Path, PathBuf},
    process::Stdio,
    time::{Duration, Instant},
};

use anyhow::{Context, Result, bail, ensure};
use solana_client::nonblocking::rpc_client::RpcClient;
use timy_escrow_client::{MPL_CORE_ID, PROGRAM_ID};
use tokio::process::{Child, Command};

#[derive(Debug, Clone)]
pub struct ValidatorConfig {
    /// JSON-RPC port; the PubSub (WebSocket) port is always `rpc_port + 1`.
    pub rpc_port: u16,
    pub faucet_port: u16,
    pub gossip_port: u16,
    pub dynamic_port_range: (u16, u16),
    pub ledger_dir: PathBuf,
    pub log_path: PathBuf,
    pub escrow_so: PathBuf,
    pub mpl_core_so: PathBuf,
}

impl ValidatorConfig {
    /// Non-default ports (8899/9900/8001 stay free for a developer's own validator).
    /// Override the base with `E2E_RPC_PORT`.
    pub fn new(work_dir: &Path) -> Self {
        let rpc_port: u16 = crate::env_or("E2E_RPC_PORT", "18899").parse().expect("E2E_RPC_PORT must be a port");
        let root = crate::repo_root();
        Self {
            rpc_port,
            faucet_port: rpc_port + 1001,
            gossip_port: rpc_port - 898,
            dynamic_port_range: (rpc_port - 897, rpc_port - 797),
            ledger_dir: work_dir.join("ledger"),
            log_path: work_dir.join("validator.log"),
            escrow_so: std::env::var_os("TIMY_ESCROW_SO")
                .map(PathBuf::from)
                .unwrap_or_else(|| root.join("escrow/target/deploy/timy_escrow.so")),
            mpl_core_so: root.join("escrow/tests/fixtures/mpl_core.so"),
        }
    }

    pub fn rpc_url(&self) -> String {
        format!("http://127.0.0.1:{}", self.rpc_port)
    }

    pub fn ws_url(&self) -> String {
        format!("ws://127.0.0.1:{}", self.rpc_port + 1)
    }
}

pub struct Validator {
    child: Child,
    pub cfg: ValidatorConfig,
}

fn port_free(port: u16) -> bool {
    TcpListener::bind(("127.0.0.1", port)).is_ok()
}

impl Validator {
    pub async fn start(cfg: ValidatorConfig) -> Result<Self> {
        for f in [&cfg.escrow_so, &cfg.mpl_core_so] {
            ensure!(f.is_file(), "missing program binary {} (run `make build` in escrow/)", f.display());
        }
        for p in [cfg.rpc_port, cfg.rpc_port + 1, cfg.faucet_port] {
            ensure!(port_free(p), "port {p} is in use — is another e2e validator still running?");
        }
        std::fs::create_dir_all(&cfg.ledger_dir)?;
        let log = File::create(&cfg.log_path).with_context(|| format!("create {}", cfg.log_path.display()))?;

        let mut cmd = Command::new(crate::env_or("SOLANA_TEST_VALIDATOR", "solana-test-validator"));
        cmd.arg("--reset")
            .arg("--quiet")
            .arg("--ledger")
            .arg(&cfg.ledger_dir)
            .args(["--bind-address", "127.0.0.1"])
            .args(["--rpc-port", &cfg.rpc_port.to_string()])
            .args(["--faucet-port", &cfg.faucet_port.to_string()])
            .args(["--gossip-port", &cfg.gossip_port.to_string()])
            .args(["--dynamic-port-range", &format!("{}-{}", cfg.dynamic_port_range.0, cfg.dynamic_port_range.1)])
            .arg("--bpf-program")
            .arg(MPL_CORE_ID.to_string())
            .arg(&cfg.mpl_core_so)
            .arg("--bpf-program")
            .arg(PROGRAM_ID.to_string())
            .arg(&cfg.escrow_so)
            .stdin(Stdio::null())
            .stdout(log.try_clone()?)
            .stderr(log)
            .kill_on_drop(true);
        let child = cmd.spawn().context("spawn solana-test-validator (is it on PATH?)")?;
        let mut v = Self { child, cfg };
        v.wait_ready(Duration::from_secs(90)).await?;
        Ok(v)
    }

    async fn wait_ready(&mut self, timeout: Duration) -> Result<()> {
        let rpc = RpcClient::new(self.cfg.rpc_url());
        let deadline = Instant::now() + timeout;
        loop {
            if let Some(status) = self.child.try_wait()? {
                bail!("solana-test-validator exited early ({status}); see {}", self.cfg.log_path.display());
            }
            let ready = async {
                rpc.get_health().await.ok()?;
                let slot = rpc.get_slot().await.ok()?;
                let core = rpc.get_account(&MPL_CORE_ID).await.ok()?;
                let escrow = rpc.get_account(&PROGRAM_ID).await.ok()?;
                (slot >= 2 && core.executable && escrow.executable).then_some(())
            }
            .await;
            if ready.is_some() {
                return Ok(());
            }
            if Instant::now() > deadline {
                bail!("validator not ready after {timeout:?}; see {}", self.cfg.log_path.display());
            }
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
    }

    /// Kill the validator and wait for it to exit (also happens on drop).
    pub async fn stop(mut self) -> Result<()> {
        self.child.kill().await.context("kill validator")?;
        Ok(())
    }
}
