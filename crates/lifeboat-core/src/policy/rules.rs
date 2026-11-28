//! The individual safety rules.

use crate::deployment::{Deployment, MountKind, Service, ServiceRole, startup_order};

use super::{Assessment, Issue, PolicyOptions, Severity};

/// Host paths that must never be copied into a rehearsal. Matching is on whole
/// path components, so `/etc` covers `/etc/ssl` but not `/etcetera`.
const FORBIDDEN_HOST_TREES: &[&str] = &[
    "/proc",
    "/sys",
    "/dev",
    "/run",
    "/var/run",
    "/boot",
    "/root",
    "/etc",
    "/var/lib/docker",
    "/var/lib/containerd",
];

/// Single files under a forbidden tree that are harmless and commonly mounted.
const ALLOWED_HOST_FILES: &[&str] = &["/etc/localtime", "/etc/timezone"];

/// The only capabilities a rehearsal workload may add. Anything not listed
/// blocks, including capabilities that do not exist yet.
const ALLOWED_CAPABILITIES: &[&str] = &[
    "CHOWN",
    "DAC_OVERRIDE",
    "FOWNER",
    "FSETID",
    "IPC_LOCK",
    "KILL",
    "NET_BIND_SERVICE",
    "SETFCAP",
    "SETGID",
    "SETPCAP",
    "SETUID",
    "SYS_CHROOT",
];

/// Assesses every service that would take part in a rehearsal.
pub fn assess(deployment: &Deployment, options: &PolicyOptions) -> Assessment {
    let mut out = Assessment::default();

    for name in &options.excluded_services {
        if !deployment.services.contains_key(name) {
            out.issues.push(issue(
                Severity::Blocker,
                "unknown-excluded-service",
                None,
                format!("excluded service {name:?} does not exist in the deployment"),
                "Fix the service name in `rehearsal.exclude_services`.",
            ));
        }
    }

    let included = deployment
        .services
        .values()
        .filter(|s| !options.excluded_services.contains(&s.name));

    let mut included_count = 0usize;
    for service in included {
        included_count += 1;
        host_access(service, &mut out);
        images(service, &mut out);
        mounts(deployment, service, options, &mut out);
        networking(service, &mut out);
        for dependency in &service.depends_on {
            if options.excluded_services.contains(&dependency.service) {
                out.issues.push(issue(
                    Severity::Blocker,
                    "excluded-dependency",
                    Some(service),
                    format!("depends on excluded service {:?}", dependency.service),
                    "Exclude this service too, or include its dependency.",
                ));
            }
        }
        if service.role == ServiceRole::UnsupportedDatabase {
            out.issues.push(issue(
                Severity::Blocker,
                "unsupported-database",
                Some(service),
                "this database engine cannot be captured consistently yet".to_owned(),
                "Only PostgreSQL is supported. Exclude the service if the upgrade does not need it.",
            ));
        }
    }

    if included_count == 0 {
        out.issues.push(issue(
            Severity::Blocker,
            "no-services",
            None,
            "no services are left to rehearse".to_owned(),
            "Check the Compose file and `rehearsal.exclude_services`.",
        ));
    }

    if let Err(cycle) = startup_order(&deployment.services) {
        out.issues.push(issue(
            Severity::Blocker,
            "dependency-cycle",
            None,
            cycle.to_string(),
            "Fix `depends_on` in the Compose file.",
        ));
    }

    for key in &deployment.unrecognized {
        out.issues.push(issue(
            Severity::Warning,
            "unrecognized-configuration",
            None,
            format!("Compose setting `{key}` is not reproduced in the rehearsal"),
            "Confirm that the upgrade does not depend on this setting.",
        ));
    }

    out.sort();
    out
}

fn issue(
    severity: Severity,
    code: &str,
    service: Option<&Service>,
    message: String,
    remediation: &str,
) -> Issue {
    Issue {
        severity,
        code: code.to_owned(),
        service: service.map(|s| s.name.clone()),
        message,
        remediation: remediation.to_owned(),
    }
}

/// Settings that weaken the container boundary.
fn host_access(service: &Service, out: &mut Assessment) {
    let mut block = |code: &str, message: String| {
        out.issues.push(issue(
            Severity::Blocker,
            code,
            Some(service),
            message,
            "Lifeboat will not run this workload. Exclude the service if the upgrade \
             does not need it.",
        ));
    };
    if service.privileged {
        block("privileged-service", "runs privileged".into());
    }
    for capability in &service.cap_add {
        let normalized = capability.to_ascii_uppercase();
        let normalized = normalized.strip_prefix("CAP_").unwrap_or(&normalized);
        if !ALLOWED_CAPABILITIES.contains(&normalized) {
            block(
                "dangerous-capability",
                format!("adds capability {normalized}"),
            );
        }
    }
    if !service.devices.is_empty() {
        block(
            "device-passthrough",
            format!(
                "passes host devices through: {}",
                service.devices.join(", ")
            ),
        );
    }
    for (key, value) in [
        ("pid", &service.pid_mode),
        ("ipc", &service.ipc_mode),
        ("userns_mode", &service.userns_mode),
        ("uts", &service.uts_mode),
    ] {
        if let Some(value) = value
            && (value == "host" || value.starts_with("container:"))
        {
            block("shared-namespace", format!("uses `{key}: {value}`"));
        }
    }
    for option in &service.security_opt {
        let weakened = ["unconfined", "disable", "systempaths"]
            .iter()
            .any(|needle| option.contains(needle));
        if weakened {
            block(
                "weakened-security-profile",
                format!("disables a security profile with `{option}`"),
            );
        }
    }
    if let Some(runtime) = &service.runtime
        && runtime != "runc"
        && runtime != "runsc"
    {
        block("custom-runtime", format!("requires runtime {runtime:?}"));
    }
    if service.cgroup_parent.is_some() {
        block("custom-cgroup-parent", "sets `cgroup_parent`".into());
    }
    if !service.volumes_from.is_empty() {
        block("volumes-from", "uses `volumes_from`".into());
    }
}

fn images(service: &Service, out: &mut Assessment) {
    if service.image.is_none() {
        out.issues.push(issue(
            Severity::Blocker,
            "no-image",
            Some(service),
            "has no image reference (build-only service)".into(),
            "Build and tag the image, then set `image:` on the service.",
        ));
    }
}

fn networking(service: &Service, out: &mut Assessment) {
    if let Some(mode) = &service.network_mode {
        let message = format!("uses `network_mode: {mode}`");
        if mode == "host" || mode.starts_with("container:") {
            out.issues.push(issue(
                Severity::Blocker,
                "host-network",
                Some(service),
                message,
                "Host and shared network namespaces cannot be isolated.",
            ));
        } else if mode.starts_with("service:") {
            out.issues.push(issue(
                Severity::Blocker,
                "shared-service-network",
                Some(service),
                message,
                "Shared network namespaces are not supported yet.",
            ));
        }
    }
    if !service.extra_hosts.is_empty() {
        out.issues.push(issue(
            Severity::Warning,
            "extra-hosts-dropped",
            Some(service),
            "`extra_hosts` entries are not applied in the rehearsal".into(),
            "If the application needs one of these names, add a rehearsal stub.",
        ));
    }
    if !service.sysctls.is_empty() {
        out.issues.push(issue(
            Severity::Warning,
            "sysctls-dropped",
            Some(service),
            "`sysctls` are not applied in the rehearsal".into(),
            "Confirm that the upgrade does not depend on these kernel settings.",
        ));
    }
}

fn mounts(
    deployment: &Deployment,
    service: &Service,
    options: &PolicyOptions,
    out: &mut Assessment,
) {
    for mount in &service.mounts {
        let key = format!("{}:{}", service.name, mount.target);
        match &mount.kind {
            MountKind::Bind(source) => {
                if is_runtime_socket(source) || is_runtime_socket(&mount.target) {
                    out.issues.push(issue(
                        Severity::Blocker,
                        "runtime-socket-mount",
                        Some(service),
                        format!("mounts a container runtime socket ({source})"),
                        "A rehearsal never receives the Docker socket. Exclude this service.",
                    ));
                } else if let Some(reason) = forbidden_host_path(source) {
                    if options.skipped_mounts.contains(&key) {
                        out.issues.push(skipped(service, &key));
                    } else {
                        out.issues.push(issue(
                            Severity::Blocker,
                            "forbidden-bind-mount",
                            Some(service),
                            format!("bind mount of {source} {reason}"),
                            "Add the mount to `rehearsal.skip_mounts` if the upgrade does \
                             not need its contents.",
                        ));
                    }
                } else if options.skipped_mounts.contains(&key) {
                    out.issues.push(skipped(service, &key));
                } else if source.ends_with(".sock") {
                    out.issues.push(issue(
                        Severity::Blocker,
                        "unix-socket-mount",
                        Some(service),
                        format!("mounts the Unix socket {source}"),
                        "A host socket bypasses network isolation. Skip or exclude it.",
                    ));
                }
            }
            MountKind::Volume(engine_name) => {
                if options.skipped_mounts.contains(&key) {
                    out.issues.push(skipped(service, &key));
                    continue;
                }
                let declared = deployment
                    .volumes
                    .values()
                    .find(|v| &v.engine_name == engine_name);
                if let Some(volume) = declared {
                    if volume.driver != "local" || !volume.driver_opts.is_empty() {
                        out.issues.push(issue(
                            Severity::Blocker,
                            "unsupported-volume-driver",
                            Some(service),
                            format!(
                                "volume {engine_name:?} uses a custom driver or driver options \
                                 (it may be network or host storage)"
                            ),
                            "Add the mount to `rehearsal.skip_mounts`, or migrate to a plain \
                             local volume.",
                        ));
                    }
                    if volume.external {
                        out.issues.push(issue(
                            Severity::Warning,
                            "external-volume",
                            Some(service),
                            format!(
                                "volume {engine_name:?} is external and may be shared with \
                                 other applications; it is only ever read"
                            ),
                            "Check that the copied data is what you expect.",
                        ));
                    }
                }
            }
            MountKind::AnonymousVolume => out.issues.push(issue(
                Severity::Warning,
                "anonymous-volume",
                Some(service),
                format!("anonymous volume at {} starts empty", mount.target),
                "Name the volume if its data matters to the upgrade.",
            )),
            MountKind::Tmpfs => {}
            MountKind::Other(kind) => out.issues.push(issue(
                Severity::Blocker,
                "unsupported-mount-type",
                Some(service),
                format!("mount type {kind:?} at {} is not supported", mount.target),
                "Exclude the service.",
            )),
        }
    }
}

fn skipped(service: &Service, key: &str) -> Issue {
    issue(
        Severity::Warning,
        "mount-skipped",
        Some(service),
        format!("mount {key} is left empty by configuration"),
        "Results do not cover behaviour that depends on this data.",
    )
}

fn is_runtime_socket(path: &str) -> bool {
    ["docker.sock", "containerd.sock", "podman.sock", "crio.sock"]
        .iter()
        .any(|name| path.ends_with(name))
}

/// Returns why a bind source may not be copied, or `None` when it may.
///
/// The check is lexical and runs on the Compose-resolved path. Symlinks are
/// handled separately at capture time, because a copy never follows them.
pub fn forbidden_host_path(source: &str) -> Option<&'static str> {
    if !source.starts_with('/') {
        return Some("is not an absolute Linux path");
    }
    if source.split('/').any(|c| c == "..") {
        return Some("contains `..`");
    }
    let mut normalized = String::new();
    for component in source.split('/').filter(|c| !c.is_empty() && *c != ".") {
        normalized.push('/');
        normalized.push_str(component);
    }
    if normalized.is_empty() {
        return Some("is the host root filesystem");
    }
    if ALLOWED_HOST_FILES.contains(&normalized.as_str()) {
        return None;
    }
    let under_forbidden = FORBIDDEN_HOST_TREES.iter().any(|tree| {
        normalized == *tree
            || normalized
                .strip_prefix(tree)
                .is_some_and(|rest| rest.starts_with('/'))
    });
    if under_forbidden {
        return Some("is inside a protected host directory");
    }
    // Copying a parent copies everything below it.
    let parent_of_forbidden = FORBIDDEN_HOST_TREES.iter().any(|tree| {
        tree.strip_prefix(normalized.as_str())
            .is_some_and(|rest| rest.starts_with('/'))
    });
    if parent_of_forbidden {
        return Some("contains a protected host directory");
    }
    if matches!(
        normalized.as_str(),
        "/home" | "/var" | "/usr" | "/opt" | "/srv" | "/mnt"
    ) {
        return Some("is a whole top-level host directory");
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::deployment::{Mount, VolumeDecl};
    use crate::image::ImageRef;

    fn service(name: &str) -> Service {
        Service {
            name: name.into(),
            image: Some(ImageRef::parse("example/app:1.0").unwrap()),
            ..Service::default()
        }
    }

    fn deployment(services: Vec<Service>) -> Deployment {
        Deployment {
            project: "p".into(),
            services: services.into_iter().map(|s| (s.name.clone(), s)).collect(),
            ..Deployment::default()
        }
    }

    fn bind(source: &str) -> Mount {
        Mount {
            kind: MountKind::Bind(source.into()),
            target: "/data".into(),
            read_only: false,
        }
    }

    fn blocker_codes(d: &Deployment, options: &PolicyOptions) -> Vec<String> {
        assess(d, options)
            .blockers()
            .map(|i| i.code.clone())
            .collect()
    }

    #[test]
    fn plain_service_is_rehearsable() {
        let d = deployment(vec![service("app")]);
        assert!(assess(&d, &PolicyOptions::default()).is_rehearsable());
    }

    #[test]
    fn every_host_escape_is_blocked() {
        type Mutation = Box<dyn Fn(&mut Service)>;
        let cases: Vec<(&str, Mutation)> = vec![
            ("privileged-service", Box::new(|s| s.privileged = true)),
            (
                "dangerous-capability",
                Box::new(|s| s.cap_add = vec!["cap_sys_admin".into()]),
            ),
            (
                "device-passthrough",
                Box::new(|s| s.devices = vec!["/dev/ttyUSB0".into()]),
            ),
            (
                "shared-namespace",
                Box::new(|s| s.pid_mode = Some("host".into())),
            ),
            (
                "shared-namespace",
                Box::new(|s| s.userns_mode = Some("host".into())),
            ),
            (
                "host-network",
                Box::new(|s| s.network_mode = Some("host".into())),
            ),
            (
                "weakened-security-profile",
                Box::new(|s| {
                    s.security_opt = vec!["seccomp=unconfined".into()];
                }),
            ),
            (
                "runtime-socket-mount",
                Box::new(|s| s.mounts = vec![bind("/var/run/docker.sock")]),
            ),
            (
                "unix-socket-mount",
                Box::new(|s| s.mounts = vec![bind("/srv/app/agent.sock")]),
            ),
            (
                "volumes-from",
                Box::new(|s| s.volumes_from = vec!["other".into()]),
            ),
        ];
        for (code, mutate) in cases {
            let mut s = service("app");
            mutate(&mut s);
            let codes = blocker_codes(&deployment(vec![s]), &PolicyOptions::default());
            assert!(codes.iter().any(|c| c == code), "{code}: got {codes:?}");
        }
    }

    #[test]
    fn audit_capabilities_are_an_allowlist() {
        // A blocklist silently allows whatever it forgot, and added capabilities
        // are passed to the rehearsal container.
        for capability in [
            "SYS_RESOURCE",
            "SYS_NICE",
            "CAP_SYS_TTY_CONFIG",
            "SOMETHING_NEW",
        ] {
            let mut s = service("app");
            s.cap_add = vec![capability.into()];
            let codes = blocker_codes(&deployment(vec![s]), &PolicyOptions::default());
            assert_eq!(codes, ["dangerous-capability"], "{capability}");
        }
        let mut s = service("app");
        s.cap_add = vec![
            "CAP_CHOWN".into(),
            "net_bind_service".into(),
            "IPC_LOCK".into(),
        ];
        assert!(assess(&deployment(vec![s]), &PolicyOptions::default()).is_rehearsable());
    }

    #[test]
    fn audit_a_directory_containing_a_protected_directory_is_refused() {
        // `/var/lib` holds `/var/lib/docker`: every volume of every application.
        for parent in ["/var/lib", "/var/lib/", "//var//lib"] {
            assert!(forbidden_host_path(parent).is_some(), "{parent} allowed");
        }
        assert_eq!(forbidden_host_path("/var/lib/myapp"), None);
    }

    #[test]
    fn socket_mounts_cannot_be_unblocked_by_skipping() {
        let mut s = service("app");
        s.mounts = vec![bind("/run/docker.sock")];
        let options = PolicyOptions {
            skipped_mounts: ["app:/data".to_owned()].into(),
            ..PolicyOptions::default()
        };
        assert_eq!(
            blocker_codes(&deployment(vec![s]), &options),
            ["runtime-socket-mount"]
        );
    }

    #[test]
    fn protected_host_paths_are_matched_by_component() {
        for bad in [
            "/",
            "/etc",
            "/etc/ssl",
            "//etc//",
            "/var/lib/docker/volumes/x",
            "/home",
            "/srv/../etc",
            "relative/path",
            "C:\\data",
        ] {
            assert!(forbidden_host_path(bad).is_some(), "{bad} allowed");
        }
        for good in [
            "/srv/paperless/media",
            "/etcetera/data",
            "/etc/localtime",
            "/mnt/tank/app",
        ] {
            assert_eq!(forbidden_host_path(good), None, "{good} blocked");
        }
    }

    #[test]
    fn network_backed_volume_is_blocked_unless_skipped() {
        let mut s = service("app");
        s.mounts = vec![Mount {
            kind: MountKind::Volume("p_data".into()),
            target: "/data".into(),
            read_only: false,
        }];
        let mut d = deployment(vec![s]);
        d.volumes.insert(
            "data".into(),
            VolumeDecl {
                engine_name: "p_data".into(),
                driver: "local".into(),
                driver_opts: [("type".to_owned(), "nfs".to_owned())].into(),
                external: false,
            },
        );
        assert_eq!(
            blocker_codes(&d, &PolicyOptions::default()),
            ["unsupported-volume-driver"]
        );
        let options = PolicyOptions {
            skipped_mounts: ["app:/data".to_owned()].into(),
            ..PolicyOptions::default()
        };
        assert!(assess(&d, &options).is_rehearsable());
    }

    #[test]
    fn excluding_a_dependency_is_blocked() {
        let mut web = service("web");
        web.depends_on = vec![crate::deployment::Dependency {
            service: "db".into(),
            condition: Default::default(),
        }];
        let d = deployment(vec![web, service("db")]);
        let options = PolicyOptions {
            excluded_services: ["db".to_owned()].into(),
            ..PolicyOptions::default()
        };
        assert_eq!(blocker_codes(&d, &options), ["excluded-dependency"]);
    }
}
