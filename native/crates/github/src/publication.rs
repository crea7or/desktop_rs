use super::{
    CloneableRepository, GitHub, cloud, decode, http::Request, valid_repository_component, version,
};
use desktop_core::{
    CancelToken, GitHubAccount, GitHubCloneTarget, GitHubPublication, GitHubRepository,
    GitHubService,
};
use url::Url;

impl GitHub {
    pub(crate) fn publish(
        &self,
        account: &GitHubAccount,
        draft: &GitHubPublication,
        reconnect: bool,
        cancel: &CancelToken,
    ) -> Result<GitHubCloneTarget, String> {
        if !valid_repository_component(&draft.owner)
            || !valid_repository_component(&draft.name)
            || (draft.organization == draft.owner.eq_ignore_ascii_case(&account.login))
        {
            return Err("Enter a valid repository name and choose your personal account or another organization as owner.".into());
        }
        let repository = GitHubRepository {
            origin: account.origin.clone(),
            owner: draft.owner.to_ascii_lowercase(),
            name: draft.name.to_ascii_lowercase(),
        };
        let row = if reconnect {
            let lookup = self.api(&repository, &[])?;
            let row: CloneableRepository = self.json(&lookup, Some(account), cancel)?;
            if !row
                .permissions
                .as_ref()
                .is_some_and(|permissions| permissions.push)
            {
                return Err(
                    "The selected account has no verified push permission for this repository."
                        .into(),
                );
            }
            row
        } else {
            self.create_empty_repository(account, draft, cancel)?
        };
        let remote = self
            .identify_remote("origin", &row.clone_url)
            .filter(|remote| remote.repository == repository)
            .ok_or("The repository returned by GitHub did not match the reviewed destination.")?;
        if !row
            .full_name
            .eq_ignore_ascii_case(&format!("{}/{}", repository.owner, repository.name))
            || row.private != draft.private
        {
            return Err(
                "The repository's owner, name or visibility did not match the reviewed destination.".into(),
            );
        }
        Ok(GitHubCloneTarget {
            repository,
            address: remote.address,
            default_branch: row.default_branch,
            private: row.private,
        })
    }

    fn create_empty_repository(
        &self,
        account: &GitHubAccount,
        draft: &GitHubPublication,
        cancel: &CancelToken,
    ) -> Result<CloneableRepository, String> {
        const UNCERTAIN: &str = "GitHub did not confirm repository creation. Use Connect existing to check before retrying.";
        let web = self
            .web(&account.origin)
            .ok_or("The GitHub account host is not configured.")?;
        let mut endpoint = if cloud(&web) {
            Url::parse("https://api.github.com/").expect("GitHub API URL")
        } else {
            web.join("api/v3/").expect("Enterprise API URL")
        };
        if draft.organization {
            endpoint
                .path_segments_mut()
                .expect("HTTPS path")
                .pop_if_empty()
                .extend(["orgs", &draft.owner, "repos"]);
        } else {
            endpoint
                .path_segments_mut()
                .expect("HTTPS path")
                .pop_if_empty()
                .extend(["user", "repos"]);
        }
        let body =
            serde_json::json!({"name": draft.name, "private": draft.private, "auto_init": false})
                .to_string();
        let token = self.access_token(&endpoint, account, cancel)?;
        if cancel.is_cancelled() {
            return Err("Repository creation was cancelled before sending the request.".into());
        }
        let response = self
            .curl
            .send(
                Request {
                    url: &endpoint,
                    version: Some(version(&endpoint)),
                    token: Some(std::str::from_utf8(token.bytes()).expect("validated ASCII token")),
                    etag: None,
                    form: None,
                    json: Some(&body),
                },
                cancel,
            )
            .map_err(|_| UNCERTAIN.to_owned())?;
        match response.status {
            201 => {}
            401 => return Err("The GitHub session expired. Sign in before reconnecting.".into()),
            403 => return Err("GitHub denied repository creation. Check the selected owner, permission and SAML authorization.".into()),
            409 | 422 => return Err("GitHub rejected the name or it is already in use. Use Connect existing to verify the repository.".into()),
            _ => return Err(UNCERTAIN.into()),
        }
        if cancel.is_cancelled()
            || !self
                .current_access(&endpoint, account)
                .is_ok_and(|current| current.same_session(&token))
        {
            return Err("The GitHub session changed. Reconnect to verify whether the repository was created.".into());
        }
        decode(&response.body).map_err(|_| "GitHub accepted creation but its reply could not be verified. Use Connect existing.".into())
    }
}
