use anyhow::Result;
use clap::Parser;

use lazydeploy::app::AppState;
use lazydeploy::cli::{handle_cli_command, Cli};
use lazydeploy::config::load_config;
use lazydeploy::providers::demo::demo_accounts;
use lazydeploy::runtime::{build_registry, run_tui};

fn main() -> Result<()> {
    let cli = Cli::parse();
    if handle_cli_command(&cli)? {
        return Ok(());
    }

    let (cfg, _path) = load_config(cli.config.as_deref())?;
    let accounts = if cli.demo {
        demo_accounts()
    } else {
        cfg.accounts.clone()
    };
    let registry = build_registry(cli.demo);
    let state = AppState::new(cfg, accounts, registry, cli.demo);

    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    rt.block_on(run_tui(state))
}
