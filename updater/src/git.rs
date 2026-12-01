use std::process::Command;

use serde::{Deserialize, Serialize};

use crate::config::Channel;

/// What the remote currently offers for the tracked channel.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Remote {
    /// Tag (`v1.4.0`) or branch name (`main`) to clone.
    pub reference: String,
    /// Commit the reference points to.
    pub commit: String,
    /// Release version without the `v` prefix (release channel only).
    pub version: Option<String>,
}

/// Resolves the tracked ref with `git ls-remote` (no clone, no API rate limit).
pub fn resolve(repo: &str, channel: &Channel) -> Result<Remote, String> {
    match channel {
        Channel::Release => {
            let out = ls_remote(repo, &["--tags"], &[])?;
            latest_release(&out).ok_or_else(|| format!("в {repo} не найдено ни одного релизного тега vX.Y.Z"))
        }
        Channel::Branch(branch) => {
            let out = ls_remote(repo, &["--heads"], &[repo_ref(branch).as_str()])?;
            let commit = out
                .lines()
                .find_map(|l| l.split_once('\t').filter(|(_, r)| *r == repo_ref(branch)).map(|(s, _)| s.to_string()))
                .ok_or_else(|| format!("ветка {branch} не найдена в {repo}"))?;
            Ok(Remote { reference: branch.clone(), commit, version: None })
        }
    }
}

fn repo_ref(branch: &str) -> String {
    format!("refs/heads/{branch}")
}

fn ls_remote(repo: &str, opts: &[&str], patterns: &[&str]) -> Result<String, String> {
    let out = Command::new("git")
        .arg("ls-remote")
        .args(opts)
        .arg("--")
        .arg(repo)
        .args(patterns)
        .env("GIT_TERMINAL_PROMPT", "0")
        .output()
        .map_err(|e| format!("не удалось запустить git: {e}"))?;
    if !out.status.success() {
        return Err(format!("git ls-remote {repo}: {}", String::from_utf8_lossy(&out.stderr).trim()));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

type SemVer = (u64, u64, u64);

fn parse_semver(tag: &str) -> Option<SemVer> {
    let mut parts = tag.strip_prefix('v')?.split('.');
    let v = (parts.next()?.parse().ok()?, parts.next()?.parse().ok()?, parts.next()?.parse().ok()?);
    parts.next().is_none().then_some(v)
}

/// Picks the highest stable `vX.Y.Z` tag. For annotated tags the peeled
/// (`^{}`) line holds the commit, so it wins over the tag-object hash.
fn latest_release(ls_remote_out: &str) -> Option<Remote> {
    let mut best: Option<(SemVer, String)> = None;
    for line in ls_remote_out.lines() {
        let Some((_, r)) = line.split_once('\t') else { continue };
        let Some(tag) = r.strip_prefix("refs/tags/") else { continue };
        if tag.ends_with("^{}") {
            continue;
        }
        if let Some(v) = parse_semver(tag)
            && best.as_ref().is_none_or(|(b, _)| v > *b) {
                best = Some((v, tag.to_string()));
            }
    }
    let (_, tag) = best?;
    let find = |r: String| {
        ls_remote_out
            .lines()
            .find_map(|l| l.split_once('\t').filter(|(_, x)| *x == r).map(|(s, _)| s.to_string()))
    };
    let commit = find(format!("refs/tags/{tag}^{{}}")).or_else(|| find(format!("refs/tags/{tag}")))?;
    Some(Remote { version: Some(tag.trim_start_matches('v').to_string()), reference: tag, commit })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn picks_highest_semver_and_peels() {
        let out = "aaa\trefs/tags/v1.2.0\n\
                   bbb\trefs/tags/v1.10.0\n\
                   ccc\trefs/tags/v1.10.0^{}\n\
                   ddd\trefs/tags/v1.9.9\n\
                   eee\trefs/tags/v2.0.0-rc1\n\
                   fff\trefs/tags/nightly\n";
        let r = latest_release(out).unwrap();
        assert_eq!(r.reference, "v1.10.0");
        assert_eq!(r.commit, "ccc");
        assert_eq!(r.version.as_deref(), Some("1.10.0"));
    }

    #[test]
    fn lightweight_tag() {
        let r = latest_release("abc\trefs/tags/v0.1.0\n").unwrap();
        assert_eq!(r.commit, "abc");
    }
}
