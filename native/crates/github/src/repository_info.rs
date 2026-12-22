use super::*;
use desktop_core::{GitHubContributor, GitHubRepositoryInfo};

#[derive(Deserialize)]
struct Contributor {
    id: u64,
    login: String,
    #[serde(rename = "type")]
    kind: String,
    avatar_url: Option<String>,
}

#[derive(Deserialize)]
struct Mentionable {
    login: String,
    name: Option<String>,
    email: Option<String>,
    avatar_url: Option<String>,
}

pub(super) fn profile_login(login: &str) -> bool {
    !login.is_empty()
        && login.len() <= 64
        && login.as_bytes()[0].is_ascii_alphanumeric()
        && login
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
}

#[derive(Deserialize)]
struct RepositoryRow {
    full_name: String,
    default_branch: String,
    parent: Option<Parent>,
}

#[derive(Deserialize)]
struct Parent {
    full_name: String,
    clone_url: String,
}

#[derive(Deserialize)]
struct Rule {
    #[serde(rename = "type")]
    kind: String,
}

#[derive(Deserialize)]
struct BranchProtection {
    name: String,
    protected: bool,
}

#[derive(Deserialize)]
struct ClassicProtection {
    required_status_checks: Option<RequiredChecks>,
    required_pull_request_reviews: Option<RequiredReviews>,
    required_linear_history: Option<Enabled>,
    required_conversation_resolution: Option<Enabled>,
    enforce_admins: Option<Enabled>,
    lock_branch: Option<Enabled>,
}

#[derive(Deserialize)]
struct RequiredChecks {
    #[serde(default)]
    contexts: Vec<String>,
}
#[derive(Deserialize)]
struct RequiredReviews {
    #[serde(default)]
    required_approving_review_count: u64,
}
#[derive(Deserialize)]
struct Enabled {
    enabled: bool,
}

impl GitHub {
    pub(crate) fn classic_protection(
        &self,
        repository: &GitHubRepository,
        branch: &str,
        account: Option<&GitHubAccount>,
        cancel: &CancelToken,
    ) -> Result<Option<Vec<String>>, String> {
        if !safe_branch(branch) {
            return Err("The protected branch name is invalid.".into());
        }
        let status: BranchProtection = self.json(
            &self.api(repository, &["branches", branch])?,
            account,
            cancel,
        )?;
        if status.name != branch {
            return Err("GitHub returned a different branch.".into());
        }
        if !status.protected {
            return Ok(None);
        }
        let rules: ClassicProtection = self.json(
            &self.api(repository, &["branches", branch, "protection"])?,
            account,
            cancel,
        )?;
        let mut labels = Vec::new();
        if let Some(checks) = rules.required_status_checks {
            labels.push("Required status checks".into());
            labels.extend(checks.contexts.iter().take(20).map(|name| short_text(name)));
        }
        if let Some(reviews) = rules.required_pull_request_reviews {
            labels.push(format!(
                "Pull request required · {} approvals",
                reviews.required_approving_review_count
            ));
        }
        for (value, label) in [
            (rules.required_linear_history, "Linear history"),
            (
                rules.required_conversation_resolution,
                "Resolved conversations",
            ),
            (rules.enforce_admins, "Applies to administrators"),
            (rules.lock_branch, "Branch locked"),
        ] {
            if value.is_some_and(|value| value.enabled) {
                labels.push(label.into());
            }
        }
        Ok(Some(labels))
    }
    pub(crate) fn repository_contributors(
        &self,
        repository: &GitHubRepository,
        account: Option<&GitHubAccount>,
        cancel: &CancelToken,
    ) -> Result<Vec<GitHubContributor>, String> {
        let cloud = repository.origin == "https://github.com";
        if account.is_some() {
            let endpoint = self.api(repository, &["mentionables", "users"])?;
            match self.get_with_accept(
                &endpoint,
                account,
                Some("Accept: application/vnd.github.jerry-maguire-preview"),
                cancel,
            ) {
                Ok(response) => {
                    let rows: Vec<Mentionable> = decode(&response.body)?;
                    let mut seen = HashSet::new();
                    return Ok(rows
                        .into_iter()
                        .filter(|row| {
                            profile_login(&row.login) && seen.insert(row.login.to_ascii_lowercase())
                        })
                        .take(5000)
                        .map(|row| {
                            let name = row
                                .name
                                .filter(|value| !value.is_empty())
                                .map(|value| short_text(&value));
                            let display = name
                                .as_deref()
                                .filter(|name| !name.contains([',', '<', '>']))
                                .unwrap_or(&row.login);
                            let email = row
                                .email
                                .filter(|value| {
                                    !value.contains([',', '<', '>'])
                                        && (desktop_core::IdentityPerson {
                                            name: display.into(),
                                            email: value.clone(),
                                        })
                                        .is_valid()
                                })
                                .or_else(|| {
                                    cloud.then(|| format!("{}@users.noreply.github.com", row.login))
                                });
                            let coauthor = email.map(|email| format!("{display} <{email}>"));
                            GitHubContributor {
                                coauthor,
                                login: row.login,
                                name,
                                avatar: row.avatar_url,
                            }
                        })
                        .collect());
                }
                Err(error) if error == NOT_FOUND => {}
                Err(error) => return Err(error),
            }
        }
        let mut endpoint = self.api(repository, &["contributors"])?;
        endpoint.query_pairs_mut().append_pair("per_page", "100");
        let rows: Vec<Contributor> = self.json(&endpoint, account, cancel)?;
        let mut seen = HashSet::new();
        Ok(rows
            .into_iter()
            .take(100)
            .filter(|row| {
                row.kind == "User" && row.id > 0 && profile_login(&row.login) && seen.insert(row.id)
            })
            .map(|row| GitHubContributor {
                coauthor: cloud.then(|| {
                    format!(
                        "{} <{}+{}@users.noreply.github.com>",
                        row.login, row.id, row.login
                    )
                }),
                login: row.login,
                name: None,
                avatar: row.avatar_url,
            })
            .collect())
    }

    pub(crate) fn read_avatar(
        &self,
        origin: &str,
        source: &str,
        cancel: &CancelToken,
    ) -> Result<Vec<u8>, String> {
        let rejected = || "The provider avatar is unavailable.".to_owned();
        let web = self.web(origin).ok_or_else(rejected)?;
        let mut url = (source.len() <= 1024)
            .then(|| Url::parse(source).ok())
            .flatten()
            .ok_or_else(rejected)?;
        let host_ok = if super::cloud(&web) {
            url.origin().ascii_serialization() == "https://avatars.githubusercontent.com"
        } else {
            url.origin() == web.origin()
        };
        let user = if super::cloud(&web) {
            url.path().strip_prefix("/u/")
        } else {
            url.path().strip_prefix("/avatars/u/")
        };
        // Desktop's lookup by address (`u/e?email=`) or a user id (`u/<id>`).
        let email = (user == Some("e"))
            .then(|| {
                url.query_pairs()
                    .find(|(key, _)| key == "email")
                    .map(|(_, value)| value.into_owned())
            })
            .flatten()
            .filter(|email| {
                email.len() <= 254
                    && email.contains('@')
                    && !email
                        .chars()
                        .any(|ch| ch.is_control() || ch.is_whitespace())
            });
        if !host_ok
            || !url.username().is_empty()
            || url.password().is_some()
            || url.fragment().is_some()
            || !(email.is_some()
                || user.is_some_and(|id| {
                    !id.is_empty() && id.bytes().all(|byte| byte.is_ascii_digit())
                }))
        {
            return Err(rejected());
        }
        url.set_query(None);
        {
            let mut query = url.query_pairs_mut();
            if let Some(email) = &email {
                query.append_pair("email", email);
            }
            query.append_pair("s", "64");
        }
        let response = self.curl.send_with_accept(
            Request {
                url: &url,
                version: None,
                token: None,
                etag: None,
                form: None,
                json: None,
            },
            Some("Accept: image/png,image/jpeg,image/webp"),
            192 * 1024,
            cancel,
        )?;
        if response.status != 200
            || response.body.len() > 180 * 1024
            || !response.headers.get("content-type").is_some_and(|value| {
                matches!(
                    value.split(';').next().unwrap_or_default(),
                    "image/png" | "image/jpeg" | "image/webp"
                )
            })
        {
            return Err(rejected());
        }
        Ok(response.body)
    }

    pub(crate) fn inspect_repository(
        &self,
        repository: &GitHubRepository,
        branch: Option<&str>,
        account: Option<&GitHubAccount>,
        cancel: &CancelToken,
    ) -> Result<GitHubRepositoryInfo, String> {
        let row: RepositoryRow = self.json(&self.api(repository, &[])?, account, cancel)?;
        let expected = format!("{}/{}", repository.owner, repository.name);
        if !row.full_name.eq_ignore_ascii_case(&expected) || !safe_branch(&row.default_branch) {
            return Err("GitHub returned a different repository or invalid default branch.".into());
        }
        let parent = row
            .parent
            .map(|parent| {
                let remote = self
                    .identify_remote("upstream", &parent.clone_url)
                    .filter(|remote| {
                        remote.repository.origin == repository.origin
                            && &remote.repository != repository
                    })
                    .ok_or("GitHub returned an unverified upstream repository.")?;
                let identity = format!("{}/{}", remote.repository.owner, remote.repository.name);
                if !parent.full_name.eq_ignore_ascii_case(&identity)
                    || !remote
                        .address
                        .eq_ignore_ascii_case(&format!("{}/{identity}.git", repository.origin))
                {
                    return Err("GitHub returned an unverified upstream address.");
                }
                Ok(remote)
            })
            .transpose()?;
        let branch = branch
            .filter(|value| safe_branch(value))
            .unwrap_or(&row.default_branch);
        let endpoint = self.api(repository, &["rules", "branches", branch])?;
        let rules = self
            .json::<Vec<Rule>>(&endpoint, account, cancel)
            .map(|rows| {
                let mut labels = rows
                    .into_iter()
                    .filter_map(|rule| {
                        (rule.kind.len() <= 64
                            && !rule.kind.is_empty()
                            && rule
                                .kind
                                .bytes()
                                .all(|c| c.is_ascii_lowercase() || c == b'_'))
                        .then(|| rule.kind.replace('_', " "))
                    })
                    .collect::<Vec<_>>();
                labels.sort();
                labels.dedup();
                labels
            });
        Ok(GitHubRepositoryInfo {
            default_branch: row.default_branch,
            parent,
            rules,
        })
    }
}
