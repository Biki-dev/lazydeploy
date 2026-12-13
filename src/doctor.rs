use anyhow::{bail, Result};
use futures_util::future::join_all;
use serde::Serialize;
use std::path::Path;
use std::time::Instant;

use crate::config::load_config;
use crate::domain::ProviderError;
use crate::providers::ProviderRegistry;

#[derive(Debug, Serialize)]
pub struct DoctorReport {
    pub ok: bool,
    pub providers: Vec<DoctorResult>,
}

#[derive(Debug, Serialize)]
pub struct DoctorResult {
    pub provider: String,
    pub account: String,
    pub ok: bool,
    pub service_count: Option<usize>,
    pub latency_ms: u128,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

pub fn run(config_path: Option<&Path>, json_output: bool) -> Result<()> {
    let (config, _) = load_config(config_path)?;
    if config.accounts.is_empty() {
        bail!("no provider accounts configured; add an account before running doctor");
    }

    let registry = ProviderRegistry::live();
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    let mut report = runtime.block_on(check_accounts(registry, config.accounts));
    report.providers.sort_by(|left, right| {
        left.provider
            .cmp(&right.provider)
            .then_with(|| left.account.cmp(&right.account))
    });
    report.ok = report.providers.iter().all(|result| result.ok);

    if json_output {
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else {
        print_human_report(&report);
    }

    if report.ok {
        Ok(())
    } else {
        bail!("provider doctor found one or more failures")
    }
}

async fn check_accounts(
    registry: ProviderRegistry,
    accounts: Vec<crate::config::AccountConfig>,
) -> DoctorReport {
    let checks = accounts.into_iter().map(|account| {
        let registry = registry.clone();
        async move {
            let provider = account.provider;
            let account_name = account.name.clone();
            let started = Instant::now();
            let result = match registry.get(provider) {
                Some(adapter) => adapter.list_services(&account).await,
                None => Err(ProviderError::Other {
                    message: "provider adapter is unavailable".to_string(),
                }),
            };
            let latency_ms = started.elapsed().as_millis();

            match result {
                Ok(services) => DoctorResult {
                    provider: provider.slug().to_string(),
                    account: account_name,
                    ok: true,
                    service_count: Some(services.len()),
                    latency_ms,
                    error: None,
                },
                Err(error) => DoctorResult {
                    provider: provider.slug().to_string(),
                    account: account_name,
                    ok: false,
                    service_count: None,
                    latency_ms,
                    error: Some(safe_error(&error)),
                },
            }
        }
    });

    DoctorReport {
        ok: false,
        providers: join_all(checks).await,
    }
}

fn safe_error(error: &ProviderError) -> String {
    error.to_string().chars().take(240).collect()
}

fn print_human_report(report: &DoctorReport) {
    println!("lazydeploy provider doctor");
    println!();

    for result in &report.providers {
        if result.ok {
            println!(
                "✓ {:<8} {:<16} services: {:<4} {} ms",
                result.provider,
                result.account,
                result.service_count.unwrap_or_default(),
                result.latency_ms
            );
        } else {
            println!(
                "✗ {:<8} {:<16} {} ({} ms)",
                result.provider,
                result.account,
                result.error.as_deref().unwrap_or("provider check failed"),
                result.latency_ms
            );
        }
    }

    let passed = report.providers.iter().filter(|result| result.ok).count();
    let failed = report.providers.len() - passed;
    println!();
    println!("Summary: {passed} passed, {failed} failed");
}

#[cfg(test)]
mod tests {
    use super::{print_human_report, DoctorReport, DoctorResult};

    #[test]
    fn report_success_is_serializable() {
        let report = DoctorReport {
            ok: true,
            providers: vec![DoctorResult {
                provider: "vercel".to_string(),
                account: "personal".to_string(),
                ok: true,
                service_count: Some(2),
                latency_ms: 12,
                error: None,
            }],
        };

        let json = serde_json::to_string(&report).unwrap();
        assert!(json.contains("\"service_count\":2"));
        assert!(!json.contains("error"));
        print_human_report(&report);
    }
}
