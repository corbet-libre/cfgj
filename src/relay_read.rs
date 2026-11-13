//! The read and edit side of the Forgejo relay driver: object reads with their comments, patches, comment edits and
//! deletions, the marker search and the maintainer lookup (the rest of the `RouterForge` trait).
//!
//! Typed `forgejo-api` calls only. A status is kept as [`Error::Http`]; exactly 404 and 410 turn into
//! `None`/`true`, nothing else does.

use crate::relay::{api_status, Error, ForgejoRelay, Repo, Result};
use cfrg::relay::{
    merge::Patch,
    model::{Actor, CommentState, IssueState, ObjectState, Snap},
};
use forgejo_api::structs::{
    Comment, DeleteLabelsOption, EditIssueCommentOption, EditIssueOption, Issue,
    IssueGetCommentsQuery, IssueListIssuesQuery, IssueListIssuesQuerySort,
    IssueListIssuesQueryState, IssueListIssuesQueryType, StateType, User,
};

/// Issues (newest first, 50 per page) the marker search looks at.
pub const MARKER_SEARCH_PAGES: u32 = 4;

fn actor(user: &Option<User>) -> Actor {
    let u = user.as_ref();
    Actor {
        id: u
            .and_then(|u| u.id)
            .map(|i| i.to_string())
            .unwrap_or_default(),
        login: u.and_then(|u| u.login.clone()).unwrap_or_default(),
    }
}

fn gone(e: &Error) -> bool {
    matches!(e.status(), Some(404 | 410))
}

fn object_of(i: &Issue, comments: Vec<CommentState>) -> Result<ObjectState> {
    let number = i
        .number
        .ok_or_else(|| Error::Api("issue lacks a number".into()))?;
    Ok(ObjectState {
        number: u64::try_from(number).map_err(|_| Error::Api("negative issue number".into()))?,
        url: i
            .html_url
            .as_ref()
            .map(|u| u.to_string())
            .unwrap_or_default(),
        author: actor(&i.user),
        snap: Snap {
            title: i.title.clone().unwrap_or_default(),
            body: i.body.clone().unwrap_or_default(),
            state: Some(match i.state {
                Some(StateType::Closed) => IssueState::Closed,
                _ => IssueState::Open,
            }),
            labels: i
                .labels
                .iter()
                .flatten()
                .filter_map(|l| l.name.clone())
                .collect(),
            assignees: i
                .assignees
                .iter()
                .flatten()
                .filter_map(|u| u.login.clone())
                .collect(),
        },
        // Forgejo has no confidential issues.
        confidential: false,
        comments,
        updated_at: i
            .updated_at
            .map(|t| u64::try_from(t.unix_timestamp()).unwrap_or(0))
            .unwrap_or(0),
    })
}

fn comment_of(c: &Comment) -> Option<CommentState> {
    Some(CommentState {
        id: u64::try_from(c.id?).ok()?,
        url: c
            .html_url
            .as_ref()
            .map(|u| u.to_string())
            .unwrap_or_default(),
        body: c.body.clone().unwrap_or_default(),
        author: actor(&c.user),
        created_at: c
            .created_at
            .map(|t| u64::try_from(t.unix_timestamp()).unwrap_or(0))
            .unwrap_or(0),
    })
}

impl ForgejoRelay {
    async fn issue_raw(&self, repo: &Repo, number: i64) -> Result<Option<Issue>> {
        match self
            .client
            .issue_get_issue(&repo.owner, &repo.name, number)
            .await
            .map_err(api_status)
        {
            Ok(i) => Ok(Some(i)),
            Err(e) if gone(&e) => Ok(None),
            Err(e) => Err(e),
        }
    }

    /// One issue with all its comments in creation order; `None` only on a definitive 404/410.
    pub async fn issue_read(&self, repo: &Repo, number: i64) -> Result<Option<ObjectState>> {
        self.conversation(repo, number, false).await
    }

    /// A pull request's title, text, author and comments (the issue side of the number).
    pub async fn pull_conversation(&self, repo: &Repo, number: i64) -> Result<Option<ObjectState>> {
        self.conversation(repo, number, true).await
    }

    async fn conversation(
        &self,
        repo: &Repo,
        number: i64,
        pull: bool,
    ) -> Result<Option<ObjectState>> {
        let Some(issue) = self.issue_raw(repo, number).await? else {
            return Ok(None);
        };
        if issue.pull_request.is_some() != pull {
            return Err(Error::Http {
                status: 422,
                message: format!(
                    "#{number} is {}a pull request",
                    if pull { "not " } else { "" }
                ),
            });
        }
        let (_, comments) = match self
            .client
            .issue_get_comments(
                &repo.owner,
                &repo.name,
                number,
                IssueGetCommentsQuery::default(),
            )
            .await
            .map_err(api_status)
        {
            Ok(c) => c,
            Err(e) if gone(&e) => return Ok(None),
            Err(e) => return Err(e),
        };
        let mut states: Vec<CommentState> = comments.iter().filter_map(comment_of).collect();
        states.sort_by_key(|c| (c.created_at, c.id));
        Ok(Some(object_of(&issue, states)?))
    }

    /// The newest issues (open and closed, no pull requests, no comments), for the marker search.
    pub async fn issues_recent(&self, repo: &Repo) -> Result<Vec<ObjectState>> {
        let mut out = Vec::new();
        for page in 1..=MARKER_SEARCH_PAGES {
            let query = IssueListIssuesQuery {
                state: Some(IssueListIssuesQueryState::All),
                r#type: Some(IssueListIssuesQueryType::Issues),
                sort: Some(IssueListIssuesQuerySort::Latest),
                ..Default::default()
            };
            let (_, batch) = self
                .client
                .issue_list_issues(&repo.owner, &repo.name, query)
                .page(page)
                .page_size(50)
                .await
                .map_err(api_status)?;
            let last = batch.len() < 50;
            for i in batch.iter().filter(|i| i.pull_request.is_none()) {
                out.push(object_of(i, Vec::new())?);
            }
            if last {
                break;
            }
        }
        Ok(out)
    }

    /// Applies a patch: title, body, state and the assignee set in one edit, then label changes.
    pub async fn issue_edit(&self, repo: &Repo, number: i64, patch: &Patch) -> Result<()> {
        let assignees = if patch.assignees_add.is_empty() && patch.assignees_remove.is_empty() {
            None
        } else {
            let Some(current) = self.issue_raw(repo, number).await? else {
                return Err(Error::Http {
                    status: 404,
                    message: format!("issue #{number} is gone"),
                });
            };
            let mut set: Vec<String> = current
                .assignees
                .iter()
                .flatten()
                .filter_map(|u| u.login.clone())
                .filter(|l| {
                    !patch
                        .assignees_remove
                        .iter()
                        .any(|r| r.eq_ignore_ascii_case(l))
                })
                .collect();
            for a in &patch.assignees_add {
                if !set.iter().any(|s| s.eq_ignore_ascii_case(a)) {
                    set.push(a.clone());
                }
            }
            Some(set)
        };
        if patch.title.is_some()
            || patch.body.is_some()
            || patch.state.is_some()
            || assignees.is_some()
        {
            #[allow(deprecated)]
            let opt = EditIssueOption {
                assignee: None,
                assignees,
                body: patch.body.clone(),
                due_date: None,
                milestone: None,
                r#ref: None,
                state: patch.state.map(|s| {
                    match s {
                        IssueState::Open => "open",
                        IssueState::Closed => "closed",
                    }
                    .to_string()
                }),
                title: patch.title.clone(),
                unset_due_date: None,
                updated_at: None,
            };
            self.client
                .issue_edit_issue(&repo.owner, &repo.name, number, opt)
                .await
                .map_err(api_status)?;
        }
        if !patch.labels_add.is_empty() {
            let labels: Vec<String> = patch.labels_add.iter().cloned().collect();
            self.labels_ensure(repo, &labels).await?;
            self.labels_add(repo, number, &labels).await?;
        }
        for label in &patch.labels_remove {
            match self
                .client
                .issue_remove_label(
                    &repo.owner,
                    &repo.name,
                    number,
                    label,
                    DeleteLabelsOption { updated_at: None },
                )
                .await
                .map_err(api_status)
            {
                Ok(()) => {}
                // A label that is not on the issue is already removed.
                Err(e) if gone(&e) => {}
                Err(e) => return Err(e),
            }
        }
        Ok(())
    }

    pub async fn comment_edit(&self, repo: &Repo, id: i64, body: &str) -> Result<()> {
        self.client
            .issue_edit_comment(
                &repo.owner,
                &repo.name,
                id,
                EditIssueCommentOption {
                    body: body.to_string(),
                    updated_at: None,
                },
            )
            .await
            .map_err(api_status)?;
        Ok(())
    }

    /// `true` when the comment is deleted or was already gone (404/410).
    pub async fn comment_delete(&self, repo: &Repo, id: i64) -> Result<bool> {
        match self
            .client
            .issue_delete_comment(&repo.owner, &repo.name, id)
            .await
            .map_err(api_status)
        {
            Ok(()) => Ok(true),
            Err(e) if gone(&e) => Ok(true),
            Err(e) => Err(e),
        }
    }

    /// `true` when the issue is deleted or was already gone (404/410).
    pub async fn issue_delete(&self, repo: &Repo, number: i64) -> Result<bool> {
        match self
            .client
            .issue_delete(&repo.owner, &repo.name, number)
            .await
            .map_err(api_status)
        {
            Ok(()) => Ok(true),
            Err(e) if gone(&e) => Ok(true),
            Err(e) => Err(e),
        }
    }

    /// Is `login` an admin or owner of the repository (may delete others' posts)? A 404 is `false`.
    pub async fn is_maintainer(&self, repo: &Repo, login: &str) -> Result<bool> {
        if !crate::relay::segment_ok(login) {
            return Err(Error::Invalid(format!("login `{login}`")));
        }
        match self
            .client
            .repo_get_repo_permissions(&repo.owner, &repo.name, login)
            .await
            .map_err(api_status)
        {
            Ok(p) => Ok(matches!(p.permission.as_deref(), Some("admin" | "owner"))
                || matches!(p.role_name.as_deref(), Some("admin" | "owner"))),
            Err(e) if gone(&e) => Ok(false),
            Err(e) => Err(e),
        }
    }

    /// The immutable repository id of a path, `None` on a definitive 404/410.
    pub async fn repo_id(&self, repo: &Repo) -> Result<Option<u64>> {
        match self
            .client
            .repo_get(&repo.owner, &repo.name)
            .await
            .map_err(api_status)
        {
            Ok(r) => Ok(r.id.and_then(|i| u64::try_from(i).ok())),
            Err(e) if gone(&e) => Ok(None),
            Err(e) => Err(e),
        }
    }
}

/// A pull request as the head flow needs it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PullInfo {
    pub number: i64,
    pub html_url: String,
    /// `open` or `closed`.
    pub state: String,
    pub merged: bool,
    pub head_sha: Option<String>,
    /// The source branch name.
    pub head_ref: String,
    /// The base branch name.
    pub base_ref: String,
}

impl ForgejoRelay {
    /// One pull request: state, merged flag and head sha; `None` on a definitive 404/410.
    pub async fn pull_read(&self, repo: &Repo, number: i64) -> Result<Option<PullInfo>> {
        match self
            .client
            .repo_get_pull_request(&repo.owner, &repo.name, number)
            .await
            .map_err(api_status)
        {
            Ok(p) => Ok(Some(PullInfo {
                number: p.number.unwrap_or(number),
                html_url: p
                    .html_url
                    .as_ref()
                    .map(|u| u.to_string())
                    .unwrap_or_default(),
                state: match p.state {
                    Some(StateType::Closed) => "closed",
                    _ => "open",
                }
                .to_string(),
                merged: p.merged.unwrap_or(false),
                head_ref: p
                    .head
                    .as_ref()
                    .and_then(|h| h.r#ref.clone())
                    .unwrap_or_default(),
                base_ref: p
                    .base
                    .as_ref()
                    .and_then(|b| b.r#ref.clone())
                    .unwrap_or_default(),
                head_sha: p.head.and_then(|h| h.sha),
            })),
            Err(e) if gone(&e) => Ok(None),
            Err(e) => Err(e),
        }
    }

    /// Closes a pull request without merging it.
    pub async fn pull_close(&self, repo: &Repo, number: i64) -> Result<()> {
        self.client
            .repo_edit_pull_request(
                &repo.owner,
                &repo.name,
                number,
                forgejo_api::structs::EditPullRequestOption {
                    allow_maintainer_edit: None,
                    assignee: None,
                    assignees: None,
                    base: None,
                    body: None,
                    due_date: None,
                    labels: None,
                    milestone: None,
                    state: Some("closed".into()),
                    title: None,
                    unset_due_date: None,
                },
            )
            .await
            .map_err(api_status)?;
        Ok(())
    }
}

/// The colour of a label the relay creates on demand (neutral grey).
const NEW_LABEL_COLOR: &str = "#808080";

impl ForgejoRelay {
    /// Creates the labels that do not exist in the repository yet, with the same name (Forgejo refuses to attach a
    /// label that does not exist; the router contract is "created on demand").
    pub async fn labels_ensure(&self, repo: &Repo, names: &[String]) -> Result<()> {
        let have: Vec<String> = self
            .client
            .issue_list_labels(
                &repo.owner,
                &repo.name,
                forgejo_api::structs::IssueListLabelsQuery::default(),
            )
            .all()
            .await
            .map_err(api_status)?
            .into_iter()
            .filter_map(|l| l.name)
            .collect();
        for name in names.iter().filter(|n| !have.contains(n)) {
            self.client
                .issue_create_label(
                    &repo.owner,
                    &repo.name,
                    forgejo_api::structs::CreateLabelOption {
                        color: NEW_LABEL_COLOR.into(),
                        description: None,
                        exclusive: None,
                        is_archived: None,
                        name: name.clone(),
                    },
                )
                .await
                .map_err(api_status)?;
        }
        Ok(())
    }
}
