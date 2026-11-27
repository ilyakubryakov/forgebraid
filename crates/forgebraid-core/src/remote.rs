use std::path::PathBuf;

use serde::Serialize;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum RemoteLocation {
    Hosted {
        host: String,
        path: String,
    },
    Local {
        #[serde(serialize_with = "crate::lossy::path")]
        path: PathBuf,
    },
    Unknown {
        url: String,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Ownership {
    Local,
    Personal,
    Work,
}

impl RemoteLocation {
    pub fn parse(url: &str) -> Self {
        let url = url.trim();
        if let Some((helper, _)) = url.split_once("::")
            && !helper.contains('/')
        {
            return unknown(url);
        }
        if let Some((scheme, rest)) = url.split_once("://") {
            return match scheme.to_ascii_lowercase().as_str() {
                "file" => match rest.find('/') {
                    Some(0) | None => Self::Local {
                        path: PathBuf::from(rest),
                    },
                    Some(start) if rest[..start].eq_ignore_ascii_case("localhost") => Self::Local {
                        path: PathBuf::from(&rest[start..]),
                    },
                    Some(_) => unknown(url),
                },
                "ssh" | "git" | "http" | "https" | "git+ssh" | "ssh+git" => {
                    let (authority, path) = rest.split_once('/').unwrap_or((rest, ""));
                    hosted(host_of(authority), path).unwrap_or_else(|| unknown(url))
                }
                _ => unknown(url),
            };
        }
        if url.starts_with('/') || url.starts_with('.') || url.starts_with('~') {
            return Self::Local {
                path: PathBuf::from(url),
            };
        }
        if let Some((authority, path)) = url.split_once(':')
            && !(cfg!(windows) && authority.len() == 1)
            && !authority.contains('/')
        {
            return hosted(host_of(authority), path).unwrap_or_else(|| unknown(url));
        }
        Self::Local {
            path: PathBuf::from(url),
        }
    }

    pub fn label(&self) -> String {
        match self {
            Self::Hosted { host, path } => match path.rsplit_once('/') {
                Some((owner, _)) => format!("{host}/{owner}"),
                None => host.clone(),
            },
            Self::Local { .. } => "local".into(),
            Self::Unknown { .. } => "unknown".into(),
        }
    }
}

fn host_of(authority: &str) -> &str {
    let without_user = authority
        .rsplit_once('@')
        .map_or(authority, |(_, host)| host);
    match without_user.strip_prefix('[') {
        Some(bracketed) => bracketed
            .split_once(']')
            .map_or(bracketed, |(host, _)| host),
        None => without_user
            .split_once(':')
            .map_or(without_user, |(host, _)| host),
    }
}

fn hosted(host: &str, path: &str) -> Option<RemoteLocation> {
    let path = path.trim_matches('/');
    let path = path.strip_prefix('~').unwrap_or(path);
    let path = path
        .strip_suffix(".git")
        .unwrap_or(path)
        .trim_end_matches('/');
    if host.is_empty() || path.is_empty() {
        return None;
    }
    Some(RemoteLocation::Hosted {
        host: host.to_ascii_lowercase(),
        path: path.to_owned(),
    })
}

fn unknown(url: &str) -> RemoteLocation {
    RemoteLocation::Unknown {
        url: redact_url(url),
    }
}

pub fn redact_url(url: &str) -> String {
    let mut result = String::with_capacity(url.len());
    let mut rest = url;
    while let Some(index) = rest.find("://") {
        let (head, tail) = rest.split_at(index + 3);
        result.push_str(head);
        let scheme = head[..index]
            .rsplit(|character: char| !character.is_ascii_alphanumeric() && character != '+')
            .next()
            .unwrap_or_default();
        let authority_end = tail.find(['/', '?', '#', ' ']).unwrap_or(tail.len());
        let authority = &tail[..authority_end];
        match authority.rsplit_once('@') {
            Some((userinfo, host)) => {
                let is_http =
                    scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https");
                match userinfo.split_once(':') {
                    _ if is_http => result.push_str("***"),
                    Some((user, _)) => {
                        result.push_str(user);
                        result.push_str(":***");
                    }
                    None => result.push_str(userinfo),
                }
                result.push('@');
                result.push_str(host);
            }
            None => result.push_str(authority),
        }
        rest = &tail[authority_end..];
    }
    result.push_str(rest);
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hosted(host: &str, path: &str) -> RemoteLocation {
        RemoteLocation::Hosted {
            host: host.into(),
            path: path.into(),
        }
    }

    #[test]
    fn parses_common_url_forms() {
        let cases = [
            (
                "git@github.com:alice/tool.git",
                hosted("github.com", "alice/tool"),
            ),
            (
                "ssh://git@git.example.org:2222/alice/tool.git",
                hosted("git.example.org", "alice/tool"),
            ),
            (
                "https://GitLab.com/group/sub/tool",
                hosted("gitlab.com", "group/sub/tool"),
            ),
            (
                "https://user@host.test/a/b.git/",
                hosted("host.test", "a/b"),
            ),
            ("ssh://git@[::1]:22/a/b", hosted("::1", "a/b")),
            (
                "ssh://host.test/~alice/tool",
                hosted("host.test", "alice/tool"),
            ),
            (
                "ext::ssh -i key host %S repo",
                RemoteLocation::Unknown {
                    url: "ext::ssh -i key host %S repo".into(),
                },
            ),
            (
                "file://server/share/tool",
                RemoteLocation::Unknown {
                    url: "file://server/share/tool".into(),
                },
            ),
            (
                "/srv/git/tool.git",
                RemoteLocation::Local {
                    path: "/srv/git/tool.git".into(),
                },
            ),
            (
                "file:///srv/git/tool.git",
                RemoteLocation::Local {
                    path: "/srv/git/tool.git".into(),
                },
            ),
            (
                "../tool",
                RemoteLocation::Local {
                    path: "../tool".into(),
                },
            ),
        ];
        for (url, expected) in cases {
            assert_eq!(RemoteLocation::parse(url), expected, "{url}");
        }
    }

    #[test]
    fn label_shows_host_and_owner() {
        assert_eq!(
            hosted("github.com", "alice/tool").label(),
            "github.com/alice"
        );
        assert_eq!(
            hosted("gitlab.com", "group/sub/tool").label(),
            "gitlab.com/group/sub"
        );
    }
}
