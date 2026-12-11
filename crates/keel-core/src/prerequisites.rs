//! Host tool prerequisites (`keel bootstrap init`, `keel serve`): which external CLIs a command
//! runs, the oldest version known to work, and a preflight that checks them before any work
//! starts. Every probe runs the tool with an explicit argument vector (`NFR-SEC-06`).

use std::fmt;
use std::process::Stdio;

use tokio::process::Command;

use crate::BootstrapTargetKind;

/// A `major.minor.patch` tool version (a missing patch component reads as `0`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct ToolVersion {
    pub major: u64,
    pub minor: u64,
    pub patch: u64,
}

impl ToolVersion {
    pub const fn new(major: u64, minor: u64, patch: u64) -> Self {
        Self {
            major,
            minor,
            patch,
        }
    }

    /// The first `[v]MAJOR.MINOR[.PATCH]` token in a tool's `--version` output, e.g.
    /// `git version 2.53.0`, `sops 3.13.3 (latest)`, `v1.3.2` or `Client Version: v1.35.0`.
    pub fn parse_from_output(output: &str) -> Option<Self> {
        output
            .split(|c: char| c.is_whitespace() || matches!(c, ',' | '(' | ')' | '"'))
            .find_map(Self::parse_token)
    }

    fn parse_token(token: &str) -> Option<Self> {
        let token = token.strip_prefix('v').unwrap_or(token);
        // Drop pre-release/build suffixes (`1.3.0-rc.1`, `2.53.0.windows.1` keeps `2.53.0`).
        let core = token.split(['-', '+']).next()?;
        let mut parts = core.split('.');
        let major = parts.next()?.parse().ok()?;
        let minor = parts.next()?.parse().ok()?;
        let patch = match parts.next() {
            Some(p) => p.parse().ok()?,
            None => 0,
        };
        Some(Self::new(major, minor, patch))
    }
}

impl fmt::Display for ToolVersion {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}.{}", self.major, self.minor, self.patch)
    }
}

/// Whether a command fails without the tool or only loses an optional step.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Need {
    Required,
    /// Optional; the text says what is skipped without it.
    Optional(&'static str),
}

/// One external CLI a command runs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolRequirement {
    pub program: &'static str,
    /// Arguments that print the version without side effects or network access.
    pub version_args: &'static [&'static str],
    /// Oldest version known to work; `None` checks only that the tool runs.
    pub min_version: Option<ToolVersion>,
    /// Why Keel needs it (shown when it is missing or too old).
    pub purpose: &'static str,
    pub need: Need,
}

/// age 1.3 added post-quantum keys (`age-keygen -pq`), the only kind Keel uses.
pub const MIN_AGE_VERSION: ToolVersion = ToolVersion::new(1, 3, 0);

/// sops 3.12.1 is the oldest release that encrypts to post-quantum age recipients (3.11 cannot;
/// 3.12.0 shipped no binaries).
pub const MIN_SOPS_VERSION: ToolVersion = ToolVersion::new(3, 12, 1);

const GIT: ToolRequirement = ToolRequirement {
    program: "git",
    version_args: &["--version"],
    min_version: None,
    purpose: "Git operations on the GitOps repositories",
    need: Need::Required,
};

const AGE_KEYGEN: ToolRequirement = ToolRequirement {
    program: "age-keygen",
    version_args: &["--version"],
    min_version: Some(MIN_AGE_VERSION),
    purpose: "generating post-quantum SOPS keys; install age",
    need: Need::Required,
};

/// Tools a full `keel bootstrap init` (core install included) runs on the operator's machine.
/// `sops` is absent: bootstrap only generates keys, and keel-server encrypts.
pub fn bootstrap_init_requirements(target: BootstrapTargetKind) -> Vec<ToolRequirement> {
    let mut tools = vec![
        GIT,
        ToolRequirement {
            program: "kubectl",
            version_args: &["version", "--client"],
            min_version: None,
            purpose: "applying Stage 0 manifests and Secrets",
            need: Need::Required,
        },
        ToolRequirement {
            program: "pulumi",
            version_args: &["version"],
            min_version: None,
            purpose: "running the Stage 0 Pulumi programs",
            need: Need::Required,
        },
        AGE_KEYGEN,
    ];
    if target == BootstrapTargetKind::Kind {
        tools.push(ToolRequirement {
            program: "docker",
            version_args: &["--version"],
            min_version: None,
            purpose: "running the kind cluster nodes",
            need: Need::Required,
        });
        tools.push(ToolRequirement {
            program: "kind",
            version_args: &["version"],
            min_version: None,
            purpose: "stale-state cleanup and the registry mirror",
            need: Need::Optional(
                "stale Stage 0 state cleanup and registry-mirror setup are skipped",
            ),
        });
    }
    tools
}

/// Tools `keel serve` runs (per-tenant SOPS keys and secret encryption, Git operations).
pub fn serve_requirements() -> Vec<ToolRequirement> {
    vec![
        GIT,
        ToolRequirement {
            program: "sops",
            version_args: &["--version", "--disable-version-check"],
            min_version: Some(MIN_SOPS_VERSION),
            purpose: "encrypting tenant secrets to post-quantum age keys",
            need: Need::Required,
        },
        AGE_KEYGEN,
    ]
}

/// What a probe found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ToolStatus {
    /// Runs; the version, when it could be read.
    Ok(Option<ToolVersion>),
    /// Not on `PATH` (or not executable).
    Missing,
    TooOld(ToolVersion),
    /// Runs, but its version could not be read although a minimum applies.
    UnknownVersion,
}

/// Runs `requirement.version_args` and classifies the result. Never fails: a tool that cannot be
/// started is [`ToolStatus::Missing`].
pub async fn probe_tool(requirement: &ToolRequirement) -> ToolStatus {
    let output = match Command::new(requirement.program)
        .args(requirement.version_args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .await
    {
        Ok(output) => output,
        Err(_) => return ToolStatus::Missing,
    };
    let text = format!(
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    classify(requirement, output.status.success(), &text)
}

fn classify(requirement: &ToolRequirement, success: bool, output: &str) -> ToolStatus {
    let version = ToolVersion::parse_from_output(output);
    match (requirement.min_version, version) {
        (Some(min), Some(found)) if found < min => ToolStatus::TooOld(found),
        (Some(_), Some(found)) => ToolStatus::Ok(Some(found)),
        (Some(_), None) => ToolStatus::UnknownVersion,
        // A presence-only check: the tool started; a non-zero exit with no version still means
        // the binary exists, so it is not reported as missing.
        (None, found) if success || found.is_some() => ToolStatus::Ok(found),
        (None, _) => ToolStatus::Ok(None),
    }
}

/// One tool that is missing or unusable.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolProblem {
    pub requirement: ToolRequirement,
    pub status: ToolStatus,
}

impl fmt::Display for ToolProblem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let req = &self.requirement;
        match &self.status {
            ToolStatus::Missing => write!(f, "`{}` not found on PATH", req.program)?,
            ToolStatus::TooOld(found) => write!(
                f,
                "`{}` {found} is too old; {} or later is required",
                req.program,
                req.min_version.expect("TooOld implies a minimum")
            )?,
            ToolStatus::UnknownVersion => write!(
                f,
                "could not read the version of `{}`; {} or later is required",
                req.program,
                req.min_version.expect("UnknownVersion implies a minimum")
            )?,
            ToolStatus::Ok(_) => write!(f, "`{}` is available", req.program)?,
        }
        write!(f, " (needed for {})", req.purpose)?;
        if let Need::Optional(skipped) = req.need {
            write!(f, "; {skipped}")?;
        }
        Ok(())
    }
}

/// Result of [`preflight`]: required tools that block the command, optional ones that only warn.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PreflightReport {
    pub blocking: Vec<ToolProblem>,
    pub warnings: Vec<ToolProblem>,
}

impl PreflightReport {
    pub fn is_ok(&self) -> bool {
        self.blocking.is_empty()
    }

    /// Multi-line, user-facing summary of the blocking problems.
    pub fn blocking_message(&self) -> String {
        let mut out = String::from("missing or outdated prerequisites:");
        for problem in &self.blocking {
            out.push_str("\n  - ");
            out.push_str(&problem.to_string());
        }
        out
    }
}

/// Probes every requirement (a handful of quick `--version` calls) and sorts the problems by
/// [`Need`].
pub async fn preflight(requirements: &[ToolRequirement]) -> PreflightReport {
    let mut report = PreflightReport::default();
    for requirement in requirements {
        let status = probe_tool(requirement).await;
        if matches!(status, ToolStatus::Ok(_)) {
            continue;
        }
        let problem = ToolProblem {
            requirement: requirement.clone(),
            status,
        };
        match requirement.need {
            Need::Required => report.blocking.push(problem),
            Need::Optional(_) => report.warnings.push(problem),
        }
    }
    report
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_are_read_from_real_tool_output() {
        let cases = [
            ("git version 2.53.0\n", ToolVersion::new(2, 53, 0)),
            ("git version 2.53.0.windows.1\n", ToolVersion::new(2, 53, 0)),
            ("sops 3.13.3 (latest)\n", ToolVersion::new(3, 13, 3)),
            ("sops 3.12.1\n", ToolVersion::new(3, 12, 1)),
            ("v1.3.2\n", ToolVersion::new(1, 3, 2)),
            ("v1.4.0-rc.1\n", ToolVersion::new(1, 4, 0)),
            (
                "Client Version: v1.35.0\nKustomize Version: v5.7.1\n",
                ToolVersion::new(1, 35, 0),
            ),
            ("v3.216.0\n", ToolVersion::new(3, 216, 0)),
            (
                "Docker version 29.9.1, build abcdef\n",
                ToolVersion::new(29, 9, 1),
            ),
            (
                "kind v0.33.0 go1.25.1 linux/amd64\n",
                ToolVersion::new(0, 33, 0),
            ),
            ("tool 2.1\n", ToolVersion::new(2, 1, 0)),
        ];
        for (output, expected) in cases {
            assert_eq!(
                ToolVersion::parse_from_output(output),
                Some(expected),
                "{output:?}"
            );
        }
        assert_eq!(ToolVersion::parse_from_output("(devel)\n"), None);
        assert_eq!(ToolVersion::parse_from_output(""), None);
    }

    #[test]
    fn versions_order_numerically() {
        assert!(ToolVersion::new(1, 10, 0) > ToolVersion::new(1, 9, 9));
        assert!(ToolVersion::new(3, 12, 0) < MIN_SOPS_VERSION);
        assert_eq!(MIN_AGE_VERSION.to_string(), "1.3.0");
    }

    #[test]
    fn classify_enforces_minimum_versions() {
        let age = AGE_KEYGEN;
        assert_eq!(
            classify(&age, true, "v1.2.1\n"),
            ToolStatus::TooOld(ToolVersion::new(1, 2, 1))
        );
        assert_eq!(
            classify(&age, true, "v1.3.0\n"),
            ToolStatus::Ok(Some(ToolVersion::new(1, 3, 0)))
        );
        assert_eq!(
            classify(&age, true, "(devel)\n"),
            ToolStatus::UnknownVersion
        );
        // Presence-only tools pass whenever they start.
        assert_eq!(classify(&GIT, false, "usage: git"), ToolStatus::Ok(None));
    }

    #[test]
    fn requirements_follow_the_target() {
        let names = |t| -> Vec<&str> {
            bootstrap_init_requirements(t)
                .iter()
                .map(|r| r.program)
                .collect()
        };
        assert_eq!(
            names(BootstrapTargetKind::Kind),
            ["git", "kubectl", "pulumi", "age-keygen", "docker", "kind"]
        );
        for target in BootstrapTargetKind::all() {
            let tools = names(*target);
            assert!(tools.contains(&"age-keygen"), "{target:?}");
            assert!(!tools.contains(&"sops"), "{target:?}");
            assert_eq!(
                tools.contains(&"docker"),
                *target == BootstrapTargetKind::Kind
            );
        }
        let kind = bootstrap_init_requirements(BootstrapTargetKind::Kind);
        assert!(matches!(kind.last().unwrap().need, Need::Optional(_)));

        let serve: Vec<_> = serve_requirements().iter().map(|r| r.program).collect();
        assert_eq!(serve, ["git", "sops", "age-keygen"]);
        // Version probes must never contact the network.
        assert!(
            serve_requirements()
                .iter()
                .find(|r| r.program == "sops")
                .unwrap()
                .version_args
                .contains(&"--disable-version-check")
        );
    }

    #[test]
    fn problems_explain_what_is_wrong_and_why() {
        let report = PreflightReport {
            blocking: vec![
                ToolProblem {
                    requirement: AGE_KEYGEN,
                    status: ToolStatus::TooOld(ToolVersion::new(1, 2, 1)),
                },
                ToolProblem {
                    requirement: GIT,
                    status: ToolStatus::Missing,
                },
            ],
            warnings: vec![],
        };
        assert!(!report.is_ok());
        let msg = report.blocking_message();
        assert!(
            msg.contains("`age-keygen` 1.2.1 is too old; 1.3.0 or later is required"),
            "{msg}"
        );
        assert!(msg.contains("`git` not found on PATH"), "{msg}");

        let kind = bootstrap_init_requirements(BootstrapTargetKind::Kind)
            .pop()
            .unwrap();
        let warning = ToolProblem {
            requirement: kind,
            status: ToolStatus::Missing,
        }
        .to_string();
        assert!(
            warning.contains("registry-mirror setup are skipped"),
            "{warning}"
        );
    }

    #[tokio::test]
    async fn preflight_reports_missing_tools_by_need() {
        let required = ToolRequirement {
            program: "keel-definitely-missing-tool",
            version_args: &["--version"],
            min_version: None,
            purpose: "tests",
            need: Need::Required,
        };
        let optional = ToolRequirement {
            need: Need::Optional("nothing"),
            ..required.clone()
        };
        let report = preflight(&[required, optional]).await;
        assert_eq!(report.blocking.len(), 1);
        assert_eq!(report.blocking[0].status, ToolStatus::Missing);
        assert_eq!(report.warnings.len(), 1);
        assert!(preflight(&[]).await.is_ok());
    }
}
