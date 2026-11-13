//! Recorded-fixture tests for the read and edit side of the Forgejo relay driver (Forgejo's documented response
//! shapes; no live call was made).

use cfgj::relay::{ForgejoRelay, Repo, Token};
use cfrg::relay::{merge::Patch, model::IssueState};
use serde_json::json;
use wiremock::matchers::{body_partial_json, header, method, path, query_param};
use wiremock::{Mock, MockServer, ResponseTemplate};

const TOKEN: &str = "fgj_FIXTURETOKEN000000";
const I5: &str = "/api/v1/repos/example-cid/demo/issues/5";

fn fx(name: &str) -> serde_json::Value {
    let p = format!("{}/tests/fixtures/{name}", env!("CARGO_MANIFEST_DIR"));
    serde_json::from_str(&std::fs::read_to_string(p).unwrap()).unwrap()
}

fn ok(code: u16, f: &str) -> ResponseTemplate {
    ResponseTemplate::new(code).set_body_json(fx(f))
}

async fn server() -> (MockServer, ForgejoRelay, Repo) {
    let s = MockServer::start().await;
    let r = ForgejoRelay::new(&s.uri(), &Token::new(TOKEN)).unwrap();
    (s, r, Repo::parse("example-cid/demo").unwrap())
}

#[tokio::test]
async fn read_returns_the_object_with_comments_in_creation_order() {
    let (s, r, repo) = server().await;
    Mock::given(method("GET"))
        .and(path(I5))
        .and(header("authorization", format!("token {TOKEN}").as_str()))
        .respond_with(ok(200, "issue_get.json"))
        .mount(&s)
        .await;
    Mock::given(method("GET"))
        .and(path(format!("{I5}/comments")))
        .respond_with(ok(200, "issue_comments.json"))
        .mount(&s)
        .await;
    let o = r.issue_read(&repo, 5).await.unwrap().expect("found");
    assert_eq!(
        (o.number, o.author.id.as_str(), o.author.login.as_str()),
        (5, "3001", "maintainer")
    );
    assert_eq!(o.snap.state, Some(IssueState::Closed));
    assert!(o.snap.labels.contains("held") && o.snap.assignees.contains("hubot"));
    assert_eq!(o.updated_at, 1_794_562_200);
    assert_eq!(
        o.comments.iter().map(|c| c.id).collect::<Vec<_>>(),
        [701, 702]
    );
}

#[tokio::test]
async fn only_a_definitive_404_or_410_is_gone() {
    for (code, gone) in [
        (404, true),
        (410, true),
        (403, false),
        (500, false),
        (429, false),
    ] {
        let (s, r, repo) = server().await;
        Mock::given(method("GET"))
            .and(path(I5))
            .respond_with(ResponseTemplate::new(code).set_body_json(json!({"message": "x"})))
            .mount(&s)
            .await;
        let got = r.issue_read(&repo, 5).await;
        if gone {
            assert!(matches!(got, Ok(None)), "{code}");
        } else {
            assert_eq!(
                got.unwrap_err().status(),
                Some(code),
                "{code} must stay an error"
            );
        }
    }
}

#[tokio::test]
async fn edit_sends_the_state_and_label_changes() {
    let (s, r, repo) = server().await;
    Mock::given(method("GET"))
        .and(path(I5))
        .respond_with(ok(200, "issue_get.json"))
        .mount(&s)
        .await;
    Mock::given(method("PATCH"))
        .and(path(I5))
        .and(body_partial_json(
            json!({"title": "New", "state": "open", "assignees": ["newbie"]}),
        ))
        .respond_with(ok(201, "issue_create.json"))
        .expect(1)
        .mount(&s)
        .await;
    Mock::given(method("GET"))
        .and(path("/api/v1/repos/example-cid/demo/labels"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("x-total-count", "1")
                .set_body_json(json!([{"id": 9, "name": "other"}])),
        )
        .expect(1)
        .mount(&s)
        .await;
    Mock::given(method("POST"))
        .and(path("/api/v1/repos/example-cid/demo/labels"))
        .and(body_partial_json(json!({"name": "bug"})))
        .respond_with(ResponseTemplate::new(201).set_body_json(json!({"id": 10, "name": "bug"})))
        .expect(1)
        .mount(&s)
        .await;
    Mock::given(method("POST"))
        .and(path(format!("{I5}/labels")))
        .and(body_partial_json(json!({"labels": ["bug"]})))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!([])))
        .expect(1)
        .mount(&s)
        .await;
    Mock::given(method("DELETE"))
        .and(path(format!("{I5}/labels/held")))
        .respond_with(ResponseTemplate::new(204))
        .expect(1)
        .mount(&s)
        .await;
    Mock::given(method("DELETE"))
        .and(path(format!("{I5}/labels/absent")))
        .respond_with(ok(404, "error_404.json"))
        .expect(1)
        .mount(&s)
        .await;
    let patch = Patch {
        title: Some("New".into()),
        state: Some(IssueState::Open),
        labels_add: ["bug".to_string()].into(),
        labels_remove: ["held".to_string(), "absent".to_string()].into(),
        assignees_add: ["newbie".to_string()].into(),
        assignees_remove: ["hubot".to_string()].into(),
        ..Default::default()
    };
    r.issue_edit(&repo, 5, &patch).await.unwrap();
}

#[tokio::test]
async fn comment_edit_and_delete() {
    let (s, r, repo) = server().await;
    let c = "/api/v1/repos/example-cid/demo/issues/comments";
    Mock::given(method("PATCH"))
        .and(path(format!("{c}/701")))
        .and(body_partial_json(json!({"body": "edited"})))
        .respond_with(ok(200, "comment_create.json"))
        .expect(1)
        .mount(&s)
        .await;
    r.comment_edit(&repo, 701, "edited").await.unwrap();
    Mock::given(method("DELETE"))
        .and(path(format!("{c}/701")))
        .respond_with(ResponseTemplate::new(204))
        .expect(1)
        .mount(&s)
        .await;
    Mock::given(method("DELETE"))
        .and(path(format!("{c}/702")))
        .respond_with(ok(404, "error_404.json"))
        .mount(&s)
        .await;
    Mock::given(method("DELETE"))
        .and(path(format!("{c}/703")))
        .respond_with(ok(403, "error_403.json"))
        .mount(&s)
        .await;
    assert!(r.comment_delete(&repo, 701).await.unwrap());
    assert!(
        r.comment_delete(&repo, 702).await.unwrap(),
        "already gone counts as deleted"
    );
    assert_eq!(
        r.comment_delete(&repo, 703).await.unwrap_err().status(),
        Some(403)
    );
}

#[tokio::test]
async fn issue_delete_treats_404_as_deleted() {
    let (s, r, repo) = server().await;
    let base = "/api/v1/repos/example-cid/demo/issues";
    Mock::given(method("DELETE"))
        .and(path(format!("{base}/5")))
        .respond_with(ResponseTemplate::new(204))
        .expect(1)
        .mount(&s)
        .await;
    Mock::given(method("DELETE"))
        .and(path(format!("{base}/6")))
        .respond_with(ok(404, "error_404.json"))
        .mount(&s)
        .await;
    Mock::given(method("DELETE"))
        .and(path(format!("{base}/7")))
        .respond_with(ok(403, "error_403.json"))
        .mount(&s)
        .await;
    assert!(r.issue_delete(&repo, 5).await.unwrap());
    assert!(r.issue_delete(&repo, 6).await.unwrap());
    assert_eq!(
        r.issue_delete(&repo, 7).await.unwrap_err().status(),
        Some(403)
    );
}

#[tokio::test]
async fn recent_issues_skip_pull_requests_and_find_the_marker() {
    let (s, r, repo) = server().await;
    Mock::given(method("GET"))
        .and(path("/api/v1/repos/example-cid/demo/issues"))
        .and(query_param("type", "issues"))
        .and(query_param("state", "all"))
        .respond_with(ok(200, "issues_recent.json"))
        .mount(&s)
        .await;
    let found = r.issues_recent(&repo).await.unwrap();
    assert_eq!(found.len(), 1);
    assert_eq!((found[0].number, found[0].author.id.as_str()), (10, "3003"));
    assert!(cfrg::relay::forge::has_marker_line(
        &found[0].snap.body,
        "<!-- cforge:marker -->"
    ));
}

#[tokio::test]
async fn maintainer_lookup_and_repo_id() {
    let (s, r, repo) = server().await;
    let perm = |u: &str| format!("/api/v1/repos/example-cid/demo/collaborators/{u}/permission");
    Mock::given(method("GET"))
        .and(path(perm("maintainer")))
        .respond_with(ok(200, "permission_admin.json"))
        .mount(&s)
        .await;
    Mock::given(method("GET"))
        .and(path(perm("hubot")))
        .respond_with(ok(200, "permission_write.json"))
        .mount(&s)
        .await;
    Mock::given(method("GET"))
        .and(path(perm("stranger")))
        .respond_with(ok(404, "error_404.json"))
        .mount(&s)
        .await;
    assert!(r.is_maintainer(&repo, "maintainer").await.unwrap());
    assert!(!r.is_maintainer(&repo, "hubot").await.unwrap());
    assert!(!r.is_maintainer(&repo, "stranger").await.unwrap());
    Mock::given(method("GET"))
        .and(path("/api/v1/repos/example-cid/demo"))
        .respond_with(ok(200, "repo_get.json"))
        .mount(&s)
        .await;
    assert_eq!(r.repo_id(&repo).await.unwrap(), Some(4321));
    let ghost = Repo::parse("example-cid/ghost").unwrap();
    Mock::given(method("GET"))
        .and(path("/api/v1/repos/example-cid/ghost"))
        .respond_with(ok(404, "error_404.json"))
        .mount(&s)
        .await;
    assert_eq!(r.repo_id(&ghost).await.unwrap(), None);
}

#[tokio::test]
async fn errors_never_show_the_token() {
    let (s, r, repo) = server().await;
    Mock::given(method("GET"))
        .and(path(I5))
        .respond_with(ok(403, "error_403.json"))
        .mount(&s)
        .await;
    let e = r.issue_read(&repo, 5).await.unwrap_err();
    assert!(!format!("{e} {e:?} {r:?}").contains(TOKEN));
}

#[tokio::test]
async fn pull_read_and_close() {
    let (s, r, repo) = server().await;
    let p = "/api/v1/repos/example-cid/demo/pulls";
    Mock::given(method("GET"))
        .and(path(format!("{p}/3")))
        .respond_with(ok(200, "pull_get.json"))
        .mount(&s)
        .await;
    Mock::given(method("GET"))
        .and(path(format!("{p}/4")))
        .respond_with(ok(404, "error_404.json"))
        .mount(&s)
        .await;
    Mock::given(method("GET"))
        .and(path(format!("{p}/5")))
        .respond_with(ok(403, "error_403.json"))
        .mount(&s)
        .await;
    let got = r.pull_read(&repo, 3).await.unwrap().expect("found");
    assert_eq!((got.state.as_str(), got.merged), ("closed", true));
    assert_eq!(
        got.head_sha.as_deref(),
        Some("aa218f56b14c9653891f9e74264a383fa43fefbd")
    );
    assert!(r.pull_read(&repo, 4).await.unwrap().is_none());
    assert_eq!(r.pull_read(&repo, 5).await.unwrap_err().status(), Some(403));
    Mock::given(method("PATCH"))
        .and(path(format!("{p}/3")))
        .and(body_partial_json(json!({"state": "closed"})))
        .respond_with(ok(201, "pull_get.json"))
        .expect(1)
        .mount(&s)
        .await;
    r.pull_close(&repo, 3).await.unwrap();
}
