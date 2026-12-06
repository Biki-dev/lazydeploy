use anyhow::{bail, Result};
use clap::{Args, Parser, Subcommand};
use std::io::{self, BufRead, Write};
use std::path::PathBuf;

use crate::config::{add_account, init_config, AccountConfig};
use crate::domain::ProviderKind;

#[derive(Debug, Parser)]
#[command(
    name = "lazydeploy",
    version = "0.1.0",
    about = "Local-first deployment operations cockpit for Vercel, Render, Fly.io, and Railway"
)]
pub struct Cli {
    /// Path to config.toml (defaults to platform config dir)
    #[arg(long, global = true)]
    pub config: Option<PathBuf>,

    /// Launch with built-in deterministic demo fixtures across all 4 providers
    #[arg(long)]
    pub demo: bool,

    #[command(subcommand)]
    pub command: Option<Commands>,
}

#[derive(Debug, Subcommand)]
pub enum Commands {
    /// Initialize configuration directory and config.toml with restrictive permissions
    Init {
        /// Overwrite existing config.toml
        #[arg(long)]
        force: bool,
    },
    /// Manage provider accounts
    Provider {
        #[command(subcommand)]
        action: ProviderCommands,
    },
}

#[derive(Debug, Subcommand)]
pub enum ProviderCommands {
    /// Add or update a provider account (vercel, render, fly, railway)
    Add(ProviderAddArgs),
}

#[derive(Debug, Args)]
pub struct ProviderAddArgs {
    /// Provider name: vercel, render, fly, or railway
    pub name: String,

    /// Account label (e.g. personal, acme-prod)
    #[arg(long, default_value = "default")]
    pub account: String,

    /// API bearer token stored in config.toml (0600)
    #[arg(long, conflicts_with = "token_env")]
    pub token: Option<String>,

    /// Environment variable name holding the API token at runtime (e.g. VERCEL_TOKEN)
    #[arg(long, conflicts_with = "token")]
    pub token_env: Option<String>,

    /// Optional Vercel team ID
    #[arg(long)]
    pub team_id: Option<String>,

    /// Optional Fly.io organization slug
    #[arg(long)]
    pub org: Option<String>,
}

pub fn handle_cli_command(cli: &Cli) -> Result<bool> {
    let cfg_path = cli.config.as_deref();
    match &cli.command {
        Some(Commands::Init { force }) => {
            let (path, created) = init_config(cfg_path, *force)?;
            if created {
                println!("Initialized lazydeploy config at {}", path.display());
            } else {
                println!(
                    "Config already exists at {} (permissions verified)",
                    path.display()
                );
            }
            Ok(true)
        }
        Some(Commands::Provider {
            action: ProviderCommands::Add(args),
        }) => {
            let provider = ProviderKind::from_str_loose(&args.name).ok_or_else(|| {
                anyhow::anyhow!(
                    "unknown provider '{}'; expected one of: vercel, render, fly, railway",
                    args.name
                )
            })?;

            let (token, token_env) = if let Some(env_name) = &args.token_env {
                if looks_like_literal_token(env_name) || !is_valid_env_var_name(env_name) {
                    bail!(
                        "--token-env expects an environment variable name (e.g. VERCEL_TOKEN), not a literal token; use --token <TOKEN> instead"
                    );
                }
                if std::env::var(env_name).is_err() {
                    eprintln!(
                        "Warning: environment variable '{env_name}' is not currently set in your shell."
                    );
                }
                (None, Some(env_name.clone()))
            } else if let Some(tok) = &args.token {
                (Some(tok.clone()), None)
            } else {
                print!(
                    "Enter API token for {} ({}) [or leave blank to set token_env later]: ",
                    provider, args.account
                );
                io::stdout().flush()?;
                let mut line = String::new();
                io::stdin().lock().read_line(&mut line)?;
                let trimmed = line.trim().to_string();
                if trimmed.is_empty() {
                    bail!("either --token, --token-env, or a non-empty stdin token is required");
                }
                (Some(trimmed), None)
            };

            let account = AccountConfig {
                provider,
                name: args.account.clone(),
                token,
                token_env,
                team_id: args.team_id.clone(),
                org_slug: args.org.clone(),
            };
            let path = add_account(cfg_path, account)?;
            println!(
                "Saved {} account '{}' in {}",
                provider,
                args.account,
                path.display()
            );
            Ok(true)
        }
        None => Ok(false),
    }
}

fn is_valid_env_var_name(s: &str) -> bool {
    let mut chars = s.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    (first.is_ascii_alphabetic() || first == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

fn looks_like_literal_token(s: &str) -> bool {
    let lower = s.to_ascii_lowercase();
    let known_prefixes = [
        "vcp_",
        "vercel_",
        "rnd_",
        "fo1_",
        "flyv1",
        "rw_",
        "ghp_",
        "gho_",
    ];
    known_prefixes.iter().any(|p| lower.starts_with(p))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_literal_token_passed_as_env_var_name() {
        assert!(looks_like_literal_token("vcp_abcdef123456"));
        assert!(looks_like_literal_token("rnd_abcdef123456"));
        assert!(is_valid_env_var_name("VERCEL_TOKEN"));
        assert!(!is_valid_env_var_name("123_BAD"));
    }
}
