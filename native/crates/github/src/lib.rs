mod accounts;
mod checks;
mod http;
mod publication;
mod repository_info;
mod workflow_approval;

const NOT_FOUND: &str =
    "GitHub could not find this repository or pull request, or it requires sign-in.";

#[cfg(test)]
mod tests;

pub use http::Curl;

use desktop_core::{
    CancelToken, GitHubAccount, GitHubCheck, GitHubCloneTarget, GitHubComparison, GitHubIssue,
    GitHubLink, GitHubPage, GitHubPublication, GitHubPullDetails, GitHubPullHead,
    GitHubPullRequest, GitHubRemote, GitHubRepository, GitHubService, GitHubSignIn, GitHubVault,
    ObjectFormat, ObjectId,
};
use http::{Request, Response};
use serde::{Deserialize, de::DeserializeOwned};
use std::{
    collections::{HashMap, HashSet},
    sync::Mutex,
};
use url::Url;

pub struct GitHub {
    curl: Curl,
    enterprise: Vec<Url>,
    cache: Mutex<HashMap<Url, Cached>>,
    accounts: Mutex<accounts::Accounts>,
    renewal_wake: accounts::RenewalWake,
    reruns: Mutex<HashMap<desktop_core::GitHubCheckTarget, std::time::Instant>>,
    approvals: Mutex<HashMap<(GitHubRepository, u64, u64), std::time::Instant>>,
    client_ids: HashMap<String, String>,
    rate_limits: Mutex<HashMap<(String, Option<u64>), std::time::Instant>>,
    vault: Option<std::sync::Arc<dyn GitHubVault>>,
}

struct Cached {
    etag: String,
    response: Response,
}

impl GitHub {
    pub fn new(curl: Curl, enterprise: &[String]) -> Self {
        Self {
            curl,
            enterprise: enterprise
                .iter()
                .filter_map(|origin| {
                    let url = Url::parse(origin.trim()).ok()?;
                    (web_url(&url) && url.path() == "/" && !cloud(&url)).then_some(url)
                })
                .collect(),
            cache: Mutex::default(),
            accounts: Mutex::default(),
            renewal_wake: Default::default(),
            reruns: Mutex::default(),
            approvals: Mutex::default(),
            client_ids: HashMap::new(),
            rate_limits: Mutex::default(),
            vault: None,
        }
    }

    pub fn enable_vault(&mut self, vault: std::sync::Arc<dyn GitHubVault>) -> Result<(), String> {
        self.restore_accounts(vault.restore()?)?;
        self.vault = Some(vault);
        Ok(())
    }

    pub fn with_client_ids(mut self, entries: impl IntoIterator<Item = (String, String)>) -> Self {
        for (origin, id) in entries {
            if let Some(url) = self.web(&origin)
                && accounts::valid_token(&id)
            {
                self.client_ids
                    .insert(url.origin().ascii_serialization(), id);
            }
        }
        self
    }

    fn web(&self, origin: &str) -> Option<Url> {
        let url = Url::parse(origin).ok()?;
        (web_url(&url) && url.path() == "/" && (cloud(&url) || self.enterprise.contains(&url)))
            .then_some(url)
    }

    fn api(&self, repository: &GitHubRepository, suffix: &[&str]) -> Result<Url, String> {
        let web = self
            .web(&repository.origin)
            .ok_or("The GitHub host is not configured.")?;
        if !valid_repository_component(&repository.owner)
            || !valid_repository_component(&repository.name)
        {
            return Err("The GitHub repository name is invalid.".into());
        }
        let mut api = if cloud(&web) {
            Url::parse("https://api.github.com/").expect("GitHub API URL")
        } else {
            web.join("api/v3/").expect("Enterprise API URL")
        };
        api.path_segments_mut()
            .expect("HTTPS path")
            .pop_if_empty()
            .extend(["repos", &repository.owner, &repository.name])
            .extend(suffix.iter().copied());
        Ok(api)
    }

    fn get(
        &self,
        url: &Url,
        account: Option<&GitHubAccount>,
        cancel: &CancelToken,
    ) -> Result<Response, String> {
        self.get_with_accept(url, account, None, cancel)
    }

    fn get_with_accept(
        &self,
        url: &Url,
        account: Option<&GitHubAccount>,
        accept: Option<&str>,
        cancel: &CancelToken,
    ) -> Result<Response, String> {
        use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
        const RATE_LIMIT: &str = "GitHub read limit reached. Wait before refreshing.";
        let limit_key = (
            url.origin().ascii_serialization(),
            account.map(|account| account.id),
        );
        if self.rate_limits.lock().is_ok_and(|mut limits| {
            limits.retain(|_, deadline| *deadline > Instant::now());
            limits.contains_key(&limit_key)
        }) {
            return Err(RATE_LIMIT.into());
        }
        let token = account
            .map(|account| self.access_token(url, account, cancel))
            .transpose()?;
        let cached_etag = if token.is_none() {
            self.cache
                .lock()
                .ok()
                .and_then(|cache| cache.get(url).map(|row| row.etag.clone()))
        } else {
            None
        };
        let request = || {
            self.curl.send_with_accept(
                Request {
                    url,
                    version: Some(version(url)),
                    token: token.as_ref().map(|secret| {
                        std::str::from_utf8(secret.bytes()).expect("validated ASCII token")
                    }),
                    etag: cached_etag.as_deref(),
                    form: None,
                    json: None,
                },
                accept,
                8 * 1024 * 1024,
                cancel,
            )
        };
        let mut response = request()?;
        if matches!(response.status, 502..=504) && !cancel.is_cancelled() {
            response = request()?;
        }
        if cancel.is_cancelled() {
            return Err("GitHub request cancelled.".into());
        }
        if let (Some(account), Some(token)) = (account, &token)
            && !self.current_access(url, account)?.same_session(token)
        {
            return Err(
                "The selected GitHub account changed during the request. Refresh to retry.".into(),
            );
        }
        if response.status == 429
            || (response.status == 403
                && (response
                    .headers
                    .get("x-ratelimit-remaining")
                    .is_some_and(|remaining| remaining == "0")
                    || response.headers.contains_key("retry-after")))
        {
            let number = |name| {
                response
                    .headers
                    .get(name)
                    .and_then(|value| value.parse::<u64>().ok())
            };
            let wait = number("retry-after")
                .or_else(|| {
                    let now = SystemTime::now().duration_since(UNIX_EPOCH).ok()?.as_secs();
                    number("x-ratelimit-reset").map(|reset| reset.saturating_sub(now))
                })
                .unwrap_or(60);
            if let Ok(mut limits) = self.rate_limits.lock() {
                limits.insert(
                    limit_key,
                    Instant::now() + Duration::from_secs(wait.clamp(1, 3600)),
                );
            }
            return Err(RATE_LIMIT.into());
        }
        match response.status {
            200 => {
                if token.is_none()
                    && let Some(etag) = response
                        .headers
                        .get("etag")
                        .filter(|value| value.len() < 1024)
                    && response.body.len() <= 512 * 1024
                    && let Ok(mut cache) = self.cache.lock()
                {
                    if cache.len() >= 64 {
                        cache.clear();
                    }
                    cache.insert(
                        url.clone(),
                        Cached {
                            etag: etag.clone(),
                            response: copy_response(&response),
                        },
                    );
                }
                Ok(response)
            }
            304 => self
                .cache
                .lock()
                .ok()
                .and_then(|cache| {
                    let cached = cache.get(url)?;
                    (Some(&cached.etag) == cached_etag.as_ref())
                        .then(|| copy_response(&cached.response))
                })
                .ok_or_else(|| "The cached GitHub result changed. Refresh to retry.".into()),
            401 => Err("GitHub authorization is required or has expired.".into()),
            403 if response.headers.contains_key("x-github-sso") => Err(
                "Authorize this account for the organization's SAML single sign-on and retry."
                    .into(),
            ),
            403 => Err("GitHub denied access. Check the repository permissions.".into()),
            404 => Err(NOT_FOUND.into()),
            300..=399 => {
                Err("GitHub redirected the request. Verify the repository's remote address.".into())
            }
            _ => Err("GitHub could not complete the request. Try again later.".into()),
        }
    }

    fn json<T: DeserializeOwned>(
        &self,
        url: &Url,
        account: Option<&GitHubAccount>,
        cancel: &CancelToken,
    ) -> Result<T, String> {
        decode(&self.get(url, account, cancel)?.body)
    }

    fn pages<T: DeserializeOwned, P: DeserializeOwned + IntoIterator<Item = T>>(
        &self,
        initial: Url,
        account: Option<&GitHubAccount>,
        cancel: &CancelToken,
    ) -> Result<Vec<T>, String> {
        let mut combined = Vec::new();
        for page in 1..=30 {
            let mut url = initial.clone();
            url.query_pairs_mut()
                .append_pair("per_page", "100")
                .append_pair("page", &page.to_string());
            let response = self.get(&url, account, cancel)?;
            combined.extend(decode::<P>(&response.body)?);
            if !response.headers.get("link").is_some_and(|value| {
                value.split(',').any(|link| {
                    link.split(';')
                        .skip(1)
                        .any(|parameter| parameter.trim() == "rel=\"next\"")
                })
            }) {
                return Ok(combined);
            }
        }
        Err("GitHub returned more pages than this preview can display. Open the repository in your browser.".into())
    }
}

/// Parse the native app's own link scheme without registering an operating-system handler.
pub fn open_repository_link(value: &str, enterprise: &[String]) -> Result<GitHubLink, String> {
    let failed = || "The native GitHub repository link is invalid or unsupported.".to_owned();
    if value.len() > 4096 || value.chars().any(char::is_control) {
        return Err(failed());
    }
    let link = Url::parse(value).map_err(|_| failed())?;
    if link.scheme() != "desktop-native"
        || link.host_str() != Some("openrepo")
        || !link.username().is_empty()
        || link.password().is_some()
        || link.port().is_some()
        || link.fragment().is_some()
    {
        return Err(failed());
    }
    let mut url = if matches!(link.path(), "" | "/") {
        None
    } else {
        Some(Url::parse(link.path().trim_start_matches('/')).map_err(|_| failed())?)
    };
    let mut pull = None;
    let mut branch = None;
    let mut file = None;
    for (key, value) in link.query_pairs() {
        match key.as_ref() {
            "url" if url.is_none() => url = Some(Url::parse(&value).map_err(|_| failed())?),
            "pr" if pull.is_none() && value.bytes().all(|byte| byte.is_ascii_digit()) => {
                pull = Some(
                    value
                        .parse::<u64>()
                        .ok()
                        .filter(|value| *value > 0)
                        .ok_or_else(failed)?,
                );
            }
            "branch" if branch.is_none() => branch = Some(value.into_owned()),
            "filepath" if file.is_none() => file = Some(value.into_owned()),
            _ => return Err(failed()),
        }
    }
    let url = url.filter(web_url).ok_or_else(failed)?;
    let origin = url.origin().ascii_serialization();
    if !cloud(&url)
        && !enterprise.iter().any(|configured| {
            Url::parse(configured.trim()).is_ok_and(|host| {
                web_url(&host) && host.path() == "/" && host.origin() == url.origin()
            })
        })
    {
        return Err(failed());
    }
    let [owner, name] = url
        .path_segments()
        .ok_or_else(failed)?
        .collect::<Vec<_>>()
        .try_into()
        .map_err(|_| failed())?;
    let name = name.strip_suffix(".git").unwrap_or(name);
    if !valid_repository_component(owner) || !valid_repository_component(name) {
        return Err(failed());
    }
    let result = GitHubLink {
        repository: GitHubRepository {
            origin,
            owner: owner.to_ascii_lowercase(),
            name: name.to_ascii_lowercase(),
        },
        pull,
        branch,
        file,
    };
    result.valid_target().then_some(result).ok_or_else(failed)
}

impl GitHubService for GitHub {
    fn avatar(&self, origin: &str, source: &str, cancel: &CancelToken) -> Result<Vec<u8>, String> {
        self.read_avatar(origin, source, cancel)
    }
    fn classic_branch_protection(
        &self,
        repository: &GitHubRepository,
        branch: &str,
        account: Option<&GitHubAccount>,
        cancel: &CancelToken,
    ) -> Result<Option<Vec<String>>, String> {
        self.classic_protection(repository, branch, account, cancel)
    }
    fn pending_fork_workflows(
        &self,
        watch: &desktop_core::GitHubCheckWatch,
        pull: &GitHubPullRequest,
        cancel: &CancelToken,
    ) -> Result<Vec<desktop_core::GitHubWorkflowApproval>, String> {
        self.fork_workflows(watch, pull, cancel)
    }

    fn approve_fork_workflow(
        &self,
        watch: &desktop_core::GitHubCheckWatch,
        pull: &GitHubPullRequest,
        run: &desktop_core::GitHubWorkflowApproval,
        cancel: &CancelToken,
    ) -> Result<(), String> {
        self.approve_workflow(watch, pull, run, cancel)
    }
    fn contributors(
        &self,
        repository: &GitHubRepository,
        account: Option<&GitHubAccount>,
        cancel: &CancelToken,
    ) -> Result<Vec<desktop_core::GitHubContributor>, String> {
        self.repository_contributors(repository, account, cancel)
    }

    fn repository_info(
        &self,
        repository: &GitHubRepository,
        branch: Option<&str>,
        account: Option<&GitHubAccount>,
        cancel: &CancelToken,
    ) -> Result<desktop_core::GitHubRepositoryInfo, String> {
        self.inspect_repository(repository, branch, account, cancel)
    }

    fn origins(&self) -> Vec<String> {
        let mut origins = vec!["https://github.com".into()];
        origins.extend(
            self.enterprise
                .iter()
                .map(|url| url.origin().ascii_serialization()),
        );
        origins.sort();
        origins.dedup();
        origins
    }
    fn verified_commit_identity(
        &self,
        account: &GitHubAccount,
        cancel: &CancelToken,
    ) -> Result<desktop_core::IdentityPerson, String> {
        let web = self
            .web(&account.origin)
            .ok_or("The GitHub account host is unavailable.")?;
        let url = if cloud(&web) {
            Url::parse("https://api.github.com/user/emails").expect("GitHub email endpoint")
        } else {
            web.join("api/v3/user/emails")
                .expect("Enterprise email endpoint")
        };
        let emails = self.pages::<VerifiedEmail, Vec<VerifiedEmail>>(url, Some(account), cancel)?;
        let email = emails.into_iter().find(|entry| entry.verified && entry.primary)
            .ok_or("Verify your primary email on GitHub before setting the practice repository's commit identity.")?;
        let identity = desktop_core::IdentityPerson {
            name: account.login.clone(),
            email: email.email,
        };
        if !identity.is_valid() {
            return Err("GitHub returned an invalid commit identity.".into());
        }
        Ok(identity)
    }
    fn git_credential(
        &self,
        repository: &GitHubRepository,
        account: &GitHubAccount,
        cancel: &CancelToken,
    ) -> Result<desktop_core::Credential, String> {
        let api = self.api(repository, &[])?;
        let access = self.access_token(&api, account, cancel)?;
        Ok(desktop_core::Credential {
            account: account.login.clone(),
            password: desktop_core::Secret::new(access.bytes().to_vec()),
            remember: false,
        })
    }
    fn watched_checks(
        &self,
        watch: &desktop_core::GitHubCheckWatch,
        cancel: &CancelToken,
    ) -> Result<Option<(ObjectId, Vec<GitHubCheck>)>, String> {
        self.watch_checks(watch, cancel)
    }

    fn rerun_check(
        &self,
        watch: &desktop_core::GitHubCheckWatch,
        tip: &ObjectId,
        target: &desktop_core::GitHubCheckTarget,
        cancel: &CancelToken,
    ) -> Result<(), String> {
        self.rerun(watch, tip, target, cancel)
    }
    fn list_issues(
        &self,
        repository: &GitHubRepository,
        account: Option<&GitHubAccount>,
        cancel: &CancelToken,
    ) -> Result<Vec<GitHubIssue>, String> {
        let mut url = self.api(repository, &["issues"])?;
        url.query_pairs_mut().append_pair("state", "open");
        let rows = self.pages::<Issue, Vec<Issue>>(url, account, cancel)?;
        let mut seen = HashSet::new();
        Ok(rows
            .into_iter()
            .filter(|issue| {
                issue.pull_request.is_none() && issue.number > 0 && seen.insert(issue.number)
            })
            .map(|issue| GitHubIssue {
                number: issue.number,
                title: short_text(&issue.title),
                author: issue
                    .user
                    .as_ref()
                    .map_or_else(|| "Unknown author".into(), |user| short_text(&user.login)),
                author_avatar: issue.user.and_then(|user| user.avatar_url),
            })
            .collect())
    }
    fn identify_remote(&self, name: &str, address: &str) -> Option<GitHubRemote> {
        if address.contains(['\\', '%', '?', '#'])
            || address.split('/').any(|part| matches!(part, "." | ".."))
            || address
                .chars()
                .any(|ch| ch.is_control() || ch.is_whitespace())
        {
            return None;
        }
        let url = if let Some(scp) = address
            .strip_prefix("git@")
            .filter(|value| !value.contains("://"))
        {
            let (host, path) = scp.split_once(':')?;
            if host.contains(['/', '@']) || path.starts_with('/') {
                return None;
            }
            Url::parse(&format!("https://{host}/{path}")).ok()?
        } else if let Some(ssh) = address.strip_prefix("ssh://git@") {
            let source = Url::parse(address).ok()?;
            if source.port().is_some() || source.password().is_some() {
                return None;
            }
            Url::parse(&format!("https://{ssh}")).ok()?
        } else {
            Url::parse(address).ok()?
        };
        if !web_url(&url) {
            return None;
        }
        let [owner, name_on_github] = url.path_segments()?.collect::<Vec<_>>().try_into().ok()?;
        let repo = name_on_github
            .strip_suffix(".git")
            .unwrap_or(name_on_github);
        if !valid_repository_component(owner) || !valid_repository_component(repo) {
            return None;
        }
        let web = self.web(&url.origin().ascii_serialization())?;
        Some(GitHubRemote {
            name: name.into(),
            address: address.into(),
            repository: GitHubRepository {
                origin: web.origin().ascii_serialization(),
                owner: owner.to_ascii_lowercase(),
                name: repo.to_ascii_lowercase(),
            },
        })
    }

    fn list_pulls(
        &self,
        repository: &GitHubRepository,
        account: Option<&GitHubAccount>,
        cancel: &CancelToken,
    ) -> Result<Vec<GitHubPullRequest>, String> {
        let mut url = self.api(repository, &["pulls"])?;
        url.query_pairs_mut().append_pair("state", "open");
        let rows = self.pages::<Pull, Vec<Pull>>(url, account, cancel)?;
        let mut seen = HashSet::new();
        rows.into_iter()
            .filter(|row| seen.insert(row.number))
            .map(|row| row.summary(repository))
            .collect()
    }

    fn pull_check_runs(
        &self,
        repository: &GitHubRepository,
        pull: &GitHubPullRequest,
        account: Option<&GitHubAccount>,
        cancel: &CancelToken,
    ) -> Result<Vec<GitHubCheck>, String> {
        self.pull_checks(repository, pull, account, cancel).0
    }

    fn pull_details(
        &self,
        repository: &GitHubRepository,
        number: u64,
        account: Option<&GitHubAccount>,
        cancel: &CancelToken,
    ) -> Result<GitHubPullDetails, String> {
        if number == 0 {
            return Err("Choose a valid pull request number.".into());
        }
        let number_string = number.to_string();
        let url = self.api(repository, &["pulls", &number_string])?;
        let row: Pull = self.json(&url, account, cancel)?;
        let pull = row.summary(repository)?;
        if pull.number != number {
            return Err("GitHub returned a different pull request.".into());
        }
        let description = row.body.unwrap_or_default();
        let commits = self
            .pages::<Commit, Vec<Commit>>(
                self.api(repository, &["pulls", &number_string, "commits"])?,
                account,
                cancel,
            )?
            .into_iter()
            .map(|row| {
                oid(&row.sha).map(|tip| desktop_core::GitHubPullCommit {
                    tip,
                    subject: short_text(&row.commit.message),
                    author: row
                        .author
                        .as_ref()
                        .filter(|user| repository_info::profile_login(&user.login))
                        .map(|user| user.login.clone()),
                    author_avatar: row.author.and_then(|user| user.avatar_url),
                })
            })
            .collect::<Result<Vec<_>, _>>()?;
        let files = self
            .pages::<ChangedFile, Vec<ChangedFile>>(
                self.api(repository, &["pulls", &number_string, "files"])?,
                account,
                cancel,
            )?
            .into_iter()
            .map(|file| (file.filename, file.status))
            .collect();
        let (checks, checks_note) = self.pull_checks(repository, &pull, account, cancel);
        // Commit/file endpoints follow the current server-side PR even when the view is old.
        let refreshed: Pull = self.json(&url, account, cancel)?;
        if refreshed.summary(repository)? != pull {
            return Err(
                "The pull request changed during review. Refresh to see the current changes."
                    .into(),
            );
        }
        Ok(GitHubPullDetails {
            pull,
            description,
            commits,
            files,
            checks,
            checks_note,
        })
    }

    fn read_pull(
        &self,
        repository: &GitHubRepository,
        number: u64,
        account: Option<&GitHubAccount>,
        cancel: &CancelToken,
    ) -> Result<GitHubPullRequest, String> {
        if number == 0 {
            return Err("Choose a valid pull request number.".into());
        }
        let row: Pull = self.json(
            &self.api(repository, &["pulls", &number.to_string()])?,
            account,
            cancel,
        )?;
        let pull = row.summary(repository)?;
        if pull.number != number {
            return Err("GitHub returned a different pull request.".into());
        }
        Ok(pull)
    }

    fn page(&self, repository: &GitHubRepository, page: GitHubPage<'_>) -> Option<String> {
        let mut web = self.web(&repository.origin)?;
        if let GitHubPage::Profile(login) = page {
            if !repository_info::profile_login(login) {
                return None;
            }
            web.path_segments_mut().ok()?.pop_if_empty().push(login);
            return Some(web.into());
        }
        if !valid_repository_component(&repository.owner)
            || !valid_repository_component(&repository.name)
        {
            return None;
        }
        {
            let mut path = web.path_segments_mut().ok()?;
            path.pop_if_empty()
                .extend([&repository.owner, &repository.name]);
            match page {
                GitHubPage::Repository => {}
                GitHubPage::Actions => {
                    path.push("actions");
                }
                GitHubPage::Pull(number) if number > 0 => {
                    path.extend(["pull", &number.to_string()]);
                }
                GitHubPage::Pull(_) => return None,
                GitHubPage::NewIssue => {
                    path.extend(["issues", "new"]);
                }
                GitHubPage::Issue(number) if number > 0 => {
                    path.extend(["issues", &number.to_string()]);
                }
                GitHubPage::Branch(branch) if safe_branch(branch) => {
                    path.extend(["tree", branch]);
                }
                GitHubPage::Commit(commit) => {
                    path.extend(["commit", commit.as_str()]);
                }
                GitHubPage::File(commit, file) => {
                    let segments = file.split('/');
                    if segments.clone().any(|part| {
                        part.is_empty()
                            || matches!(part, "." | "..")
                            || part.contains('\\')
                            || part.chars().any(char::is_control)
                    }) {
                        return None;
                    }
                    path.extend(["blob", commit.as_str()]).extend(segments);
                }
                GitHubPage::Compare { base, head }
                    if safe_branch(base) && safe_compare_head(head) =>
                {
                    path.extend(["compare", &format!("{base}...{head}")]);
                }
                _ => return None,
            }
        }
        if matches!(page, GitHubPage::Compare { .. }) {
            web.query_pairs_mut().append_pair("expand", "1");
        }
        Some(web.into())
    }

    fn compare(
        &self,
        repository: &GitHubRepository,
        base: Option<&str>,
        head: &str,
        account: Option<&GitHubAccount>,
        cancel: &CancelToken,
    ) -> Result<GitHubComparison, String> {
        let default;
        let base = if let Some(base) = base {
            base
        } else {
            default = self
                .json::<RepositoryInfo>(&self.api(repository, &[])?, account, cancel)?
                .default_branch;
            &default
        };
        if !safe_branch(base) || !safe_compare_head(head) {
            return Err("Choose valid GitHub base and head branches.".into());
        }
        let range = format!("{base}...{head}");
        let path = self.api(repository, &["compare", &range])?;
        let response: Comparison = self.json(&path, account, cancel)?;
        let commits = response
            .commits
            .into_iter()
            .map(|row| oid(&row.sha).map(|tip| (tip, short_text(&row.commit.message))))
            .collect::<Result<Vec<_>, _>>()?;
        if commits.len() as u64 != response.ahead_by {
            return Err("The compare result exceeds the native preview's commit limit. Review the range in your browser.".into());
        }
        let base_tip = oid(&response.base_commit.sha)?;
        let head_tip = commits
            .last()
            .map(|(tip, _)| tip.clone())
            .unwrap_or(oid(&response.merge_base_commit.sha)?);
        Ok(GitHubComparison {
            base: base.into(),
            head: head.into(),
            base_tip,
            head_tip,
            ahead: response.ahead_by,
            behind: response.behind_by,
            commits,
            files: response
                .files
                .into_iter()
                .map(|file| (file.filename, file.status))
                .collect(),
        })
    }

    fn accounts(&self, origin: &str) -> Vec<GitHubAccount> {
        self.account_rows(origin)
    }

    fn cloneable_repositories(
        &self,
        account: &GitHubAccount,
        cancel: &CancelToken,
    ) -> Result<Vec<GitHubCloneTarget>, String> {
        let web = self
            .web(&account.origin)
            .ok_or("The GitHub account host is not configured.")?;
        let mut url = if cloud(&web) {
            Url::parse("https://api.github.com/user/repos").expect("GitHub user repositories URL")
        } else {
            web.join("api/v3/user/repos")
                .expect("Enterprise user repositories URL")
        };
        url.query_pairs_mut()
            .append_pair("visibility", "all")
            .append_pair("affiliation", "owner,collaborator,organization_member")
            .append_pair("sort", "full_name");
        let repositories = self.pages::<CloneableRepository, Vec<CloneableRepository>>(
            url,
            Some(account),
            cancel,
        )?;
        let mut seen = HashSet::new();
        Ok(repositories
            .into_iter()
            .filter_map(|row| {
                if !safe_branch(&row.default_branch)
                    || row.permissions.is_some_and(|permissions| !permissions.pull)
                {
                    return None;
                }
                let remote = self.identify_remote("origin", &row.clone_url)?;
                if remote.repository.origin != account.origin
                    || !row.full_name.eq_ignore_ascii_case(&format!(
                        "{}/{}",
                        remote.repository.owner, remote.repository.name
                    ))
                {
                    return None;
                }
                Some(GitHubCloneTarget {
                    repository: remote.repository,
                    address: remote.address,
                    default_branch: row.default_branch,
                    private: row.private,
                })
            })
            .filter(|target| seen.insert(target.repository.clone()))
            .collect())
    }

    fn sign_in_available(&self, origin: &str) -> bool {
        self.has_sign_in(origin)
    }

    fn publish_repository(
        &self,
        account: &GitHubAccount,
        draft: &GitHubPublication,
        reconnect: bool,
        cancel: &CancelToken,
    ) -> Result<GitHubCloneTarget, String> {
        self.publish(account, draft, reconnect, cancel)
    }

    fn begin_sign_in(&self, origin: &str, cancel: &CancelToken) -> Result<GitHubSignIn, String> {
        self.start_device(origin, cancel)
    }

    fn finish_sign_in(&self, id: u64, cancel: &CancelToken) -> Result<GitHubAccount, String> {
        self.poll_device(id, cancel)
    }

    fn cancel_sign_in(&self, id: u64) {
        self.forget_pending(id);
    }

    fn sign_out(&self, account: &GitHubAccount) -> Result<(), String> {
        self.forget_account(account)
    }
}

fn version(url: &Url) -> &'static str {
    if url.host_str() == Some("api.github.com") {
        "2026-03-10"
    } else {
        "2022-11-28"
    }
}

fn web_url(url: &Url) -> bool {
    url.scheme() == "https"
        && url.host().is_some()
        && url.username().is_empty()
        && url.password().is_none()
        && url.fragment().is_none()
        && url.query().is_none()
}

fn cloud(url: &Url) -> bool {
    url.host_str() == Some("github.com") && url.port().is_none()
}

fn valid_repository_component(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 100
        && !matches!(value, "." | "..")
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-'))
}

fn safe_branch(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 512
        && !value.contains(['\\', ':'])
        && !value.contains("..")
        && value
            .split('/')
            .all(|part| !part.is_empty() && !matches!(part, "." | ".."))
        && !value.chars().any(|c| c.is_control() || c.is_whitespace())
}

fn safe_compare_head(value: &str) -> bool {
    value.split_once(':').map_or_else(
        || safe_branch(value),
        |(owner, branch)| valid_repository_component(owner) && safe_branch(branch),
    )
}

fn oid(value: &str) -> Result<ObjectId, String> {
    ObjectId::parse(
        value.as_bytes(),
        if value.len() == 64 {
            ObjectFormat::Sha256
        } else {
            ObjectFormat::Sha1
        },
    )
    .ok_or_else(|| "GitHub returned an invalid commit ID.".into())
}

fn decode<T: DeserializeOwned>(bytes: &[u8]) -> Result<T, String> {
    serde_json::from_slice(bytes).map_err(|_| "GitHub returned an unsupported response.".into())
}

fn copy_response(response: &Response) -> Response {
    Response {
        status: response.status,
        headers: response.headers.clone(),
        body: response.body.clone(),
    }
}

fn short_text(value: &str) -> String {
    value
        .lines()
        .next()
        .unwrap_or_default()
        .chars()
        .filter(|ch| {
            !ch.is_control() && !matches!(ch, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
        })
        .take(512)
        .collect()
}

#[derive(Deserialize)]
struct Pull {
    number: u64,
    title: String,
    user: Option<User>,
    body: Option<String>,
    draft: Option<bool>,
    state: String,
    created_at: Option<String>,
    base: Branch,
    head: Branch,
}

impl Pull {
    fn summary(&self, expected: &GitHubRepository) -> Result<GitHubPullRequest, String> {
        let base = self
            .base
            .repo
            .as_ref()
            .filter(|repo| {
                repo.id > 0
                    && repo
                        .full_name
                        .eq_ignore_ascii_case(&format!("{}/{}", expected.owner, expected.name))
            })
            .ok_or("GitHub returned a pull request for a different base repository.")?;
        if self.number == 0 || !safe_branch(&self.base.name) || !safe_branch(&self.head.name) {
            return Err("GitHub returned an invalid pull request reference.".into());
        }
        Ok(GitHubPullRequest {
            number: self.number,
            title: short_text(&self.title),
            author: self
                .user
                .as_ref()
                .map_or_else(|| "Unknown author".into(), |user| short_text(&user.login)),
            author_avatar: self.user.as_ref().and_then(|user| user.avatar_url.clone()),
            draft: self.draft.unwrap_or_default(),
            open: self.state == "open",
            created_at: self.created_at.as_deref().map(short_text),
            base_repository_id: base.id,
            base: self.base.name.clone(),
            base_tip: oid(&self.base.sha)?,
            head: GitHubPullHead {
                repository_id: self
                    .head
                    .repo
                    .as_ref()
                    .map(|repo| repo.id)
                    .filter(|id| *id > 0),
                owner: self
                    .head
                    .repo
                    .as_ref()
                    .and_then(|repo| repo.full_name.split_once('/'))
                    .and_then(|(owner, _)| {
                        valid_repository_component(owner).then(|| owner.to_owned())
                    }),
                name: self
                    .head
                    .repo
                    .as_ref()
                    .and_then(|repo| repo.full_name.split_once('/'))
                    .and_then(|(_, name)| {
                        valid_repository_component(name).then(|| name.to_owned())
                    }),
                branch: self.head.name.clone(),
                tip: oid(&self.head.sha)?,
            },
        })
    }
}

#[derive(Deserialize)]
struct User {
    login: String,
    avatar_url: Option<String>,
}

#[derive(Deserialize)]
struct VerifiedEmail {
    email: String,
    primary: bool,
    verified: bool,
}

#[derive(Deserialize)]
struct Issue {
    number: u64,
    title: String,
    user: Option<User>,
    pull_request: Option<serde_json::Value>,
}
#[derive(Deserialize)]
struct Branch {
    #[serde(rename = "ref")]
    name: String,
    sha: String,
    repo: Option<Repo>,
}
#[derive(Deserialize)]
struct Repo {
    id: u64,
    full_name: String,
}
#[derive(Deserialize)]
struct Commit {
    sha: String,
    commit: CommitMessage,
    author: Option<User>,
}
#[derive(Deserialize)]
struct CommitMessage {
    message: String,
}
#[derive(Deserialize)]
struct ChangedFile {
    filename: String,
    status: String,
}
#[derive(Deserialize)]
struct RepositoryInfo {
    default_branch: String,
}
#[derive(Deserialize)]
struct CloneableRepository {
    full_name: String,
    clone_url: String,
    default_branch: String,
    private: bool,
    permissions: Option<RepositoryPermissions>,
}

#[derive(Deserialize)]
struct RepositoryPermissions {
    pull: bool,
    #[serde(default)]
    push: bool,
}
#[derive(Deserialize)]
struct Comparison {
    base_commit: Commit,
    merge_base_commit: Commit,
    ahead_by: u64,
    behind_by: u64,
    commits: Vec<Commit>,
    #[serde(default)]
    files: Vec<ChangedFile>,
}
#[derive(Deserialize)]
struct Checks {
    check_runs: Vec<Check>,
}
#[derive(Deserialize)]
struct Check {
    id: Option<u64>,
    head_sha: Option<String>,
    check_suite: Option<CheckSuiteId>,
    app: Option<CheckApp>,
    name: String,
    status: String,
    conclusion: Option<String>,
}
#[derive(Deserialize)]
struct CheckSuiteId {
    id: u64,
}
#[derive(Deserialize)]
struct CheckApp {
    slug: Option<String>,
}
impl IntoIterator for Checks {
    type Item = Check;
    type IntoIter = std::vec::IntoIter<Check>;
    fn into_iter(self) -> Self::IntoIter {
        self.check_runs.into_iter()
    }
}
