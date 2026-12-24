//! Общая настройка запросов в интернет.

use std::time::Duration;
use ureq::config::ConfigBuilder;
use ureq::tls::{RootCerts, TlsConfig};
use ureq::typestate::AgentScope;

/// Сертификаты берём у системы, а не вшитые: так работает и за антивирусом,
/// который проверяет трафик своим сертификатом.
pub fn builder() -> ConfigBuilder<AgentScope> {
    ureq::Agent::config_builder()
        .timeout_connect(Some(Duration::from_secs(15)))
        .http_status_as_error(false)
        .tls_config(TlsConfig::builder().root_certs(RootCerts::PlatformVerifier).build())
}

/// Для коротких запросов.
pub fn http() -> ureq::Agent {
    builder().timeout_global(Some(Duration::from_secs(20))).build().into()
}
