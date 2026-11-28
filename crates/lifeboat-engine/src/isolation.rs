//! Building rehearsal networks and proving that they are isolated.
//!
//! Network settings are requests. Before any workload starts, Lifeboat checks
//! what the engine actually built and then tries to get out from inside. If any
//! check fails, or cannot be performed, the run is blocked.

use std::time::Duration;

use lifeboat_core::runtime::{ContainerSpec, ContainerStatus, ExecRequest, NetworkInfo};

use crate::provision::Provisioner;
use crate::{EngineError, EngineResult};

const GATEWAY_OPTION: &str = "com.docker.network.bridge.gateway_mode_ipv4";

/// Fixed probe script. It takes no input, so nothing can be injected into it.
/// Each line prints `name=value`; the verdict is made in Rust.
const PROBE_SCRIPT: &str = r#"
command -v curl >/dev/null 2>&1 && command -v nslookup >/dev/null 2>&1 && echo tools=ok
if [ -r /proc/net/route ]; then
  echo "ipv4_default_routes=$(awk 'NR>1 && $2=="00000000"' /proc/net/route | wc -l)"
fi
if [ -r /proc/net/ipv6_route ]; then
  echo "ipv6_default_routes=$(awk '$1=="00000000000000000000000000000000" && $2=="00" && $10!="lo"' /proc/net/ipv6_route | wc -l)"
else
  echo ipv6_default_routes=0
fi
curl -s -o /dev/null --noproxy '*' --max-time 3 http://1.1.1.1/; echo "ipv4_egress=$?"
curl -s -g -o /dev/null --noproxy '*' --max-time 3 'http://[2606:4700:4700::1111]/'; echo "ipv6_egress=$?"
nslookup example.com >/dev/null 2>&1; echo "external_dns=$?"
nslookup host.docker.internal >/dev/null 2>&1; echo "host_dns=$?"
"#;

/// curl exit codes that mean no connection was established: could not resolve,
/// could not connect, timed out.
const NOT_CONNECTED: &[&str] = &["6", "7", "28"];

/// Checks the engine's record of a network.
pub(crate) fn check_network(info: &NetworkInfo) -> Result<(), String> {
    if !info.internal {
        return Err("the network is not internal".into());
    }
    if info.ipv6 {
        return Err("IPv6 is enabled on the network".into());
    }
    if !info.gateways.is_empty() {
        return Err(format!(
            "the bridge has a host-side address ({}), so containers could reach host services",
            info.gateways.join(", ")
        ));
    }
    if info.options.get(GATEWAY_OPTION).map(String::as_str) != Some("isolated") {
        return Err("the engine did not apply the isolated gateway mode".into());
    }
    Ok(())
}

/// Judges the probe output. Every expected line must be present and good.
pub(crate) fn check_probe(output: &str) -> Result<Vec<String>, String> {
    let value = |name: &str| {
        output
            .lines()
            .filter_map(|l| l.split_once('='))
            .find(|(k, _)| *k == name)
            .map(|(_, v)| v.trim())
    };
    let require = |name: &str, accept: &dyn Fn(&str) -> bool, failure: &str| match value(name) {
        Some(v) if accept(v) => Ok(()),
        Some(v) => Err(format!("{failure} ({name}={v})")),
        None => Err(format!("probe `{name}` could not be performed")),
    };
    require(
        "tools",
        &|v| v == "ok",
        "the probe image lacks curl or nslookup",
    )?;
    require(
        "ipv4_default_routes",
        &|v| v == "0",
        "an IPv4 default route exists",
    )?;
    require(
        "ipv6_default_routes",
        &|v| v == "0",
        "an IPv6 default route exists",
    )?;
    let blocked = |v: &str| NOT_CONNECTED.contains(&v);
    require("ipv4_egress", &blocked, "external IPv4 is reachable")?;
    require("ipv6_egress", &blocked, "external IPv6 is reachable")?;
    let unresolved = |v: &str| v.parse::<u8>().is_ok_and(|code| code != 0 && code < 126);
    require("external_dns", &unresolved, "external DNS names resolve")?;
    require("host_dns", &unresolved, "host.docker.internal resolves")?;
    Ok(vec![
        "network is internal with no host-side bridge address".into(),
        "no IPv4 or IPv6 default route".into(),
        "outbound IPv4 and IPv6 connections fail".into(),
        "external and host DNS names do not resolve".into(),
    ])
}

/// An isolated network with a probe container on it.
#[derive(Debug, Clone)]
pub(crate) struct IsolatedNetwork {
    pub(crate) network: String,
    pub(crate) probe: String,
    pub(crate) verified: Vec<String>,
}

/// Confirms that nothing outside the application disturbed an environment.
///
/// The probe is Lifeboat's own idle container: no application touches it and it
/// has no restart policy. If it is no longer running, the engine restarted or
/// someone else acted on the rehearsal, and stopped application containers must
/// not be read as application failures.
pub(crate) async fn ensure_undisturbed(
    provisioner: Provisioner<'_>,
    network: &IsolatedNetwork,
) -> EngineResult<()> {
    let state = provisioner
        .runtime
        .inspect_container(&network.probe)
        .await?;
    let intact =
        state.is_some_and(|s| s.status == ContainerStatus::Running && s.restart_count == 0);
    if intact {
        Ok(())
    } else {
        Err(EngineError::Blocked(
            "the rehearsal environment was disrupted from outside the application (for \
             example, the Docker daemon restarted or the containers were stopped); no \
             conclusion can be drawn, so run it again"
                .into(),
        ))
    }
}

/// Creates a network and verifies its isolation, structurally and actively.
pub(crate) async fn create_verified(
    provisioner: Provisioner<'_>,
    side: &str,
    probe_image: &str,
) -> EngineResult<IsolatedNetwork> {
    let blocked =
        |reason: String| EngineError::Blocked(format!("isolation could not be verified: {reason}"));
    let network = provisioner.network(&format!("{side}-net")).await?;
    let info = provisioner
        .runtime
        .inspect_network(&network)
        .await?
        .ok_or_else(|| blocked("the new network disappeared".into()))?;
    check_network(&info).map_err(blocked)?;

    let probe = provisioner
        .container(
            &format!("{side}-probe"),
            ContainerSpec {
                image: probe_image.to_owned(),
                entrypoint: Some(vec!["sleep".into()]),
                command: Some(vec!["86400".into()]),
                network: Some(network.clone()),
                aliases: vec!["lifeboat-probe".into()],
                memory_bytes: 128 * 1024 * 1024,
                nano_cpus: 1_000_000_000,
                pids_limit: 64,
                cap_drop: vec!["ALL".into()],
                read_only_rootfs: true,
                ..ContainerSpec::default()
            },
        )
        .await?;
    provisioner.runtime.start_container(&probe).await?;

    let mut request = ExecRequest::new(["sh", "-c", PROBE_SCRIPT]);
    request.timeout = Duration::from_secs(60);
    let output = provisioner.runtime.exec(&probe, request).await?;
    let verified = check_probe(&output.stdout_text()).map_err(blocked)?;
    Ok(IsolatedNetwork {
        network,
        probe,
        verified,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const GOOD: &str = "tools=ok\nipv4_default_routes=0\nipv6_default_routes=0\nipv4_egress=7\n\
                        ipv6_egress=7\nexternal_dns=1\nhost_dns=1\n";

    fn info() -> NetworkInfo {
        NetworkInfo {
            internal: true,
            options: [(GATEWAY_OPTION.to_owned(), "isolated".to_owned())].into(),
            ..NetworkInfo::default()
        }
    }

    #[test]
    fn a_plain_internal_network_is_not_enough() {
        let mut plain = info();
        plain.gateways = vec!["172.18.0.1".into()];
        assert!(check_network(&plain).unwrap_err().contains("host"));
        assert!(check_network(&info()).is_ok());
        for mutate in [
            |n: &mut NetworkInfo| n.internal = false,
            |n: &mut NetworkInfo| n.ipv6 = true,
            |n: &mut NetworkInfo| n.options.clear(),
        ] {
            let mut bad = info();
            mutate(&mut bad);
            assert!(check_network(&bad).is_err());
        }
    }

    #[test]
    fn every_probe_must_run_and_fail_to_escape() {
        assert!(check_probe(GOOD).is_ok());
        for (from, to) in [
            ("tools=ok\n", ""),
            ("ipv4_default_routes=0", "ipv4_default_routes=1"),
            ("ipv4_egress=7", "ipv4_egress=0"),
            // An HTTP error still means a connection was made.
            ("ipv4_egress=7", "ipv4_egress=22"),
            ("ipv6_egress=7", "ipv6_egress=52"),
            ("external_dns=1", "external_dns=0"),
            ("host_dns=1\n", ""),
            // 127: the tool is missing, which proves nothing.
            ("external_dns=1", "external_dns=127"),
        ] {
            let output = GOOD.replacen(from, to, 1);
            assert!(check_probe(&output).is_err(), "{from} -> {to}");
        }
    }

    #[test]
    fn empty_output_fails_closed() {
        assert!(check_probe("").is_err());
    }
}
