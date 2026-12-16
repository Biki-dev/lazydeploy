use anyhow::{bail, Result};
use clap::{Args, Parser, Subcommand};
use std::io::{self, BufRead, Write};
use std::path::PathBuf;

use crate::config::{add_account, data_dir, init_config, load_config, AccountConfig};
use crate::doctor;
use crate::domain::ProviderKind;
use crate::env::{append_audit, compare, export_dotenv, export_json, write_export, AuditRecord};
use crate::providers::{demo::demo_accounts, ProviderRegistry};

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
    /// Check configured provider access without launching the TUI
    Doctor {
        /// Print machine-readable JSON output
        #[arg(long)]
        json: bool,
    },
    /// Read and manage provider environment variables
    Env {
        #[command(subcommand)]
        action: EnvCommands,
    },
}

#[derive(Debug, Subcommand)]
pub enum EnvCommands {
    /// Read variables with values redacted
    List(EnvTargetArgs),
    /// Compare two environments without printing secret values
    Compare(EnvCompareArgs),
    /// Export a redacted environment snapshot
    Export(EnvExportArgs),
    /// Add or update one variable with confirmation
    Set(EnvMutationArgs),
    /// Delete one variable with confirmation
    Delete(EnvDeleteArgs),
}

#[derive(Debug, Args, Clone)]
pub struct EnvTargetArgs {
    #[arg(long)]
    pub provider: String,
    #[arg(long, default_value = "default")]
    pub account: String,
    #[arg(long)]
    pub service: String,
    #[arg(long, default_value = "production")]
    pub environment: String,
}

#[derive(Debug, Args, Clone)]
pub struct EnvCompareArgs {
    #[command(flatten)]
    pub target: EnvTargetArgs,
    #[arg(long)]
    pub from: String,
    #[arg(long)]
    pub to: String,
}

#[derive(Debug, Args, Clone)]
pub struct EnvExportArgs {
    #[command(flatten)]
    pub target: EnvTargetArgs,
    #[arg(long)]
    pub output: Option<PathBuf>,
    #[arg(long, default_value = "json", value_parser = ["json", "dotenv"])]
    pub format: String,
}

#[derive(Debug, Args, Clone)]
pub struct EnvMutationArgs {
    #[command(flatten)]
    pub target: EnvTargetArgs,
    #[arg(long)]
    pub key: String,
    #[arg(long)]
    pub value: String,
    #[arg(long)]
    pub yes: bool,
}

#[derive(Debug, Args, Clone)]
pub struct EnvDeleteArgs {
    #[command(flatten)]
    pub target: EnvTargetArgs,
    #[arg(long)]
    pub key: String,
    #[arg(long)]
    pub yes: bool,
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
        Some(Commands::Doctor { json }) => {
            doctor::run(cfg_path, *json)?;
            Ok(true)
        }
        Some(Commands::Env { action }) => {
            handle_env_command(cli, action)?;
            Ok(true)
        }
        None => Ok(false),
    }
}

enum EnvOperation {
    List,
    Compare(EnvCompareArgs),
    Export(EnvExportArgs),
    Set(EnvMutationArgs),
    Delete(EnvDeleteArgs),
}

fn handle_env_command(cli: &Cli, action: &EnvCommands) -> Result<()> {
    let (config, _) = load_config(cli.config.as_deref())?;
    let (target, operation) = match action {
        EnvCommands::List(args) => (args.clone(), EnvOperation::List),
        EnvCommands::Compare(args) => (args.target.clone(), EnvOperation::Compare(args.clone())),
        EnvCommands::Export(args) => (args.target.clone(), EnvOperation::Export(args.clone())),
        EnvCommands::Set(args) => (args.target.clone(), EnvOperation::Set(args.clone())),
        EnvCommands::Delete(args) => (args.target.clone(), EnvOperation::Delete(args.clone())),
    };
    let provider = ProviderKind::from_str_loose(&target.provider).ok_or_else(|| {
        anyhow::anyhow!(
            "unknown provider '{}'; expected vercel, render, fly, or railway",
            target.provider
        )
    })?;
    let accounts = if cli.demo {
        demo_accounts()
    } else {
        config.accounts
    };
    let account = accounts
        .iter()
        .find(|a| a.provider == provider && a.name == target.account)
        .cloned()
        .ok_or_else(|| {
            anyhow::anyhow!(
                "account '{}' for {} was not found in config",
                target.account,
                provider
            )
        })?;
    let registry = if cli.demo {
        ProviderRegistry::demo()
    } else {
        ProviderRegistry::live()
    };
    let adapter = registry
        .get(provider)
        .cloned()
        .ok_or_else(|| anyhow::anyhow!("provider adapter '{}' is unavailable", provider.slug()))?;
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;

    match operation {
        EnvOperation::List => {
            let vars = runtime.block_on(adapter.list_environment_variables(
                &account,
                &target.service,
                &target.environment,
            ))?;
            println!(
                "{}",
                serde_json::to_string_pretty(
                    &vars.iter().map(|v| v.redacted()).collect::<Vec<_>>()
                )?
            );
        }
        EnvOperation::Compare(args) => {
            let from = runtime.block_on(adapter.list_environment_variables(
                &account,
                &target.service,
                &args.from,
            ))?;
            let to = runtime.block_on(adapter.list_environment_variables(
                &account,
                &target.service,
                &args.to,
            ))?;
            println!("{}", serde_json::to_string_pretty(&compare(&from, &to))?);
        }
        EnvOperation::Export(args) => {
            let vars = runtime.block_on(adapter.list_environment_variables(
                &account,
                &target.service,
                &target.environment,
            ))?;
            let content = if args.format == "dotenv" {
                export_dotenv(&vars)
            } else {
                export_json(&vars)?
            };
            let path = args.output.unwrap_or_else(|| {
                data_dir().join("exports").join(format!(
                    "{}-{}-env.{}",
                    target.service, target.environment, args.format
                ))
            });
            write_export(&path, &content)?;
            println!("exported redacted environment to {}", path.display());
        }
        EnvOperation::Set(args) => {
            confirm_mutation(
                args.yes,
                &format!(
                    "set {} in {} / {}",
                    args.key, target.service, target.environment
                ),
            )?;
            runtime.block_on(adapter.set_environment_variable(
                &account,
                &target.service,
                &target.environment,
                &args.key,
                &args.value,
            ))?;
            append_audit(AuditRecord {
                timestamp: chrono::Utc::now(),
                action: "set".into(),
                provider,
                account: account.name.clone(),
                service: target.service,
                environment: target.environment,
                key: args.key.clone(),
                value: crate::env::redact_value(&args.value),
            })?;
            println!("updated {} (value redacted)", args.key);
        }
        EnvOperation::Delete(args) => {
            confirm_mutation(
                args.yes,
                &format!(
                    "delete {} in {} / {}",
                    args.key, target.service, target.environment
                ),
            )?;
            runtime.block_on(adapter.delete_environment_variable(
                &account,
                &target.service,
                &target.environment,
                &args.key,
            ))?;
            append_audit(AuditRecord {
                timestamp: chrono::Utc::now(),
                action: "delete".into(),
                provider,
                account: account.name.clone(),
                service: target.service,
                environment: target.environment,
                key: args.key.clone(),
                value: "[REDACTED]".into(),
            })?;
            println!("deleted {}", args.key);
        }
    }
    Ok(())
}

fn confirm_mutation(skip: bool, description: &str) -> Result<()> {
    if skip {
        return Ok(());
    }
    print!("Confirm {description}? Type 'yes' to continue: ");
    io::stdout().flush()?;
    let mut answer = String::new();
    io::stdin().read_line(&mut answer)?;
    if answer.trim() != "yes" {
        bail!("operation cancelled; no provider change was made");
    }
    Ok(())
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
        "vcp_", "vercel_", "rnd_", "fo1_", "flyv1", "rw_", "ghp_", "gho_",
    ];
    known_prefixes.iter().any(|p| lower.starts_with(p))
}
