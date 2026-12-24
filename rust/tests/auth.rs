//! Sign in with Discord (OAuth2 code + PKCE, identify scope) against a fake
//! Discord that checks the PKCE verifier (port of test_auth.py).

mod common;

use std::sync::Arc;

use common::*;
use serde_json::json;
use shard::app::oauth::DiscordOAuth;
use shard::app::state::AppState;

const CLIENT_ID: &str = "123456789012345678";
const REDIRECT: &str = "http://127.0.0.1:53134/auth/callback";

async fn app(f: &FakeDiscord, root: &std::path::Path, with_client: bool, problem: &str) -> Server {
    std::env::set_var("CHUNK_SIZE_BYTES", "1000");
    std::env::set_var("LOCAL_OBJECT_LIMIT_BYTES", "2000");
    let mut st = AppState::new(&root.join("data"), REDIRECT, problem, f.net());
    st.start_services = false;
    if with_client {
        *st.oauth.write().unwrap() = Some(Arc::new(DiscordOAuth::new(CLIENT_ID, REDIRECT, &f.net()).unwrap()));
    }
    serve(Arc::new(st), None).await
}

async fn sign_in(s: &Server, f: &FakeDiscord) -> (u16, String) {
    let (_, v) = s.json(s.post("/api/auth/start")).await;
    let url = v["url"].as_str().unwrap();
    assert!(url.starts_with("https://discord.com/oauth2/authorize?"));
    let back = f.authorize(url);
    let path = back.strip_prefix("http://127.0.0.1:53134").unwrap();
    let r = s.http.get(s.url(path)).send().await.unwrap();
    (r.status().as_u16(), r.text().await.unwrap())
}

#[tokio::test(flavor = "multi_thread")]
async fn signed_out_first_launch_and_launch_token() {
    let f = FakeDiscord::start().await;
    let d = tempfile::tempdir().unwrap();
    let s = app(&f, d.path(), true, "").await;
    let (_, me) = s.json(s.get("/api/auth/me")).await;
    assert_eq!(me, json!({"signed_in": false, "user": null, "first_run": true, "sign_in_available": true, "needs_client_id": false,
        "client_id": CLIENT_ID, "redirect_uri": REDIRECT, "problem": null}));
    let (c, v) = s.json(s.get("/api/files")).await;
    assert!(c == 401 && v["code"] == "signed_out");
    assert_eq!(s.get("/api/settings/storage").send().await.unwrap().status(), 401);
    assert_eq!(s.http.get(s.url("/api/auth/me")).send().await.unwrap().status(), 401);
    assert_eq!(s.http.post(s.url("/api/auth/start")).send().await.unwrap().status(), 401);
    assert_eq!(s.json(s.get("/api/health")).await.1, json!({"ok": true, "provider": null}));
}

#[tokio::test(flavor = "multi_thread")]
async fn sign_in_round_trip_keeps_no_discord_token() {
    let f = FakeDiscord::start().await;
    let d = tempfile::tempdir().unwrap();
    let s = app(&f, d.path(), true, "").await;
    let (c, text) = sign_in(&s, &f).await;
    assert!(c == 200 && text.contains("Signed in as Nelly"), "{text}");
    assert!(text.contains("connect your storage"), "the browser tab says setup isn't finished: {text}");
    let form = f.s().token_forms[0].clone();
    assert!(form["grant_type"] == "authorization_code" && form["client_id"] == CLIENT_ID);
    assert!(!form.contains_key("client_secret") && form["code_verifier"].len() >= 43);
    let (_, me) = s.json(s.get("/api/auth/me")).await;
    assert!(me["signed_in"] == true && me["user"]["display_name"] == "Nelly" && me["first_run"] == false);
    // once storage is decided, signing in again doesn't mention setup
    assert_eq!(s.json(s.get("/api/settings/storage")).await.1["setup"], "");
    assert_eq!(s.json(s.put("/api/settings/setup").json(&json!({"setup": "nonsense"}))).await.0, 422);
    assert_eq!(s.json(s.put("/api/settings/setup").json(&json!({"setup": "later"}))).await.0, 200);
    let (_, text) = sign_in(&s, &f).await;
    assert!(!text.contains("connect your storage"));
    assert_eq!(s.json(s.get("/api/settings/storage")).await.1["setup"], "later", "kept across sign-ins");
    assert!(me["user"]["avatar_url"].as_str().unwrap().starts_with("https://cdn.discordapp.com/avatars/80351110224678912/"));
    assert_eq!(s.json(s.get("/api/files")).await.1, json!([]));
    // the access token was used once, revoked, and never written to disk
    assert_eq!(f.s().revoked, ["access-1", "access-2"]);
    assert!(f.s().live_tokens.is_empty());
    let mut on_disk = String::new();
    for p in stored_files(&d.path().join("data")) {
        if p.extension().is_some_and(|e| e == "json") {
            on_disk.push_str(&std::fs::read_to_string(p).unwrap());
        }
    }
    assert!(!on_disk.contains("access-") && !on_disk.contains("\"r\""));
    let session: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(d.path().join("data").join("session.json")).unwrap()).unwrap();
    assert_eq!(session, json!({"user_id": "80351110224678912"}));
    let lib = s.state.library().unwrap();
    assert_eq!(lib.activity.entries()[0]["text"], "Signed in with Discord as Nelly");
}

#[tokio::test(flavor = "multi_thread")]
async fn state_is_single_use_issuer_checked_and_cancel_handled() {
    let f = FakeDiscord::start().await;
    let d = tempfile::tempdir().unwrap();
    let s = app(&f, d.path(), true, "").await;
    let (_, v) = s.json(s.post("/api/auth/start")).await;
    let back = f.authorize(v["url"].as_str().unwrap());
    let path = back.strip_prefix("http://127.0.0.1:53134").unwrap().to_string();
    assert_eq!(s.http.get(s.url(&path)).send().await.unwrap().status(), 200);
    let again = s.http.get(s.url(&path)).send().await.unwrap(); // replay
    assert_eq!(again.status(), 400);
    assert!(again.text().await.unwrap().contains("expired"));
    assert_eq!(s.http.get(s.url("/auth/callback?code=x&state=not-ours")).send().await.unwrap().status(), 400);
    assert_eq!(f.s().token_forms.len(), 1, "neither reached Discord");

    let (_, v) = s.json(s.post("/api/auth/start")).await;
    let back = f.authorize(v["url"].as_str().unwrap()).replace("iss=https%3A%2F%2Fdiscord.com", "iss=https%3A%2F%2Fevil.example");
    let r = s.http.get(s.url(back.strip_prefix("http://127.0.0.1:53134").unwrap())).send().await.unwrap();
    assert_eq!(r.status(), 400);
    assert_eq!(f.s().token_forms.len(), 1);

    let r = s.http.get(s.url("/auth/callback?error=access_denied&state=x")).send().await.unwrap();
    assert_eq!(r.status(), 400);
    assert!(r.text().await.unwrap().contains("cancelled"));

    // Discord no longer recognises the code
    let (_, v) = s.json(s.post("/api/auth/start")).await;
    let back = f.authorize(v["url"].as_str().unwrap());
    f.s().oauth_codes.clear();
    let r = s.http.get(s.url(back.strip_prefix("http://127.0.0.1:53134").unwrap())).send().await.unwrap();
    assert_eq!(r.status(), 400);
    assert!(r.text().await.unwrap().contains("refused"));
}

#[tokio::test(flavor = "multi_thread")]
async fn callback_page_escapes_names() {
    let f = FakeDiscord::start().await;
    let d = tempfile::tempdir().unwrap();
    f.s().oauth_user["global_name"] = json!("<script>x</script>");
    let s = app(&f, d.path(), true, "").await;
    let (_, text) = sign_in(&s, &f).await;
    assert!(!text.contains("<script>x") && text.contains("&lt;script&gt;"));
}

#[tokio::test(flavor = "multi_thread")]
async fn sign_out_resume_and_legacy_files() {
    let f = FakeDiscord::start().await;
    let d = tempfile::tempdir().unwrap();
    // files added before sign-in existed belong to the first user who signs in
    let data_dir = d.path().join("data");
    let old = shard::app::state::build_library(&data_dir, f.net(), false).await.unwrap();
    old.add(&write(d.path(), "old.txt", b"from before sign-in"), "old.txt", "").await.unwrap();
    old.close().await;
    drop(old);
    let s = app(&f, d.path(), true, "").await;
    sign_in(&s, &f).await;
    let names: Vec<String> = s.json(s.get("/api/files")).await.1.as_array().unwrap().iter().map(|x| x["name"].as_str().unwrap().to_string()).collect();
    assert_eq!(names, ["old.txt"]);
    assert!(data_dir.join("users").join("80351110224678912").join("index.db").is_file());

    upload(&s, "a.txt", b"hello", "").await;
    assert_eq!(s.post("/api/auth/logout").send().await.unwrap().status(), 204);
    assert_eq!(s.get("/api/files").send().await.unwrap().status(), 401);
    sign_in(&s, &f).await;
    assert_eq!(s.json(s.get("/api/files")).await.1.as_array().unwrap().len(), 2, "data stays; signing back in reopens it");
    s.state.close_library().await;
    let again = AppState::new(&data_dir, REDIRECT, "", f.net());
    assert!(again.resume().await && again.user().unwrap()["id"] == "80351110224678912");
}

#[tokio::test(flavor = "multi_thread")]
async fn enter_client_id_and_port_problem() {
    let f = FakeDiscord::start().await;
    let d = tempfile::tempdir().unwrap();
    let s = app(&f, d.path(), false, "").await;
    let (_, me) = s.json(s.get("/api/auth/me")).await;
    assert!(me["needs_client_id"] == true && me["sign_in_available"] == false);
    assert_eq!(s.post("/api/auth/start").send().await.unwrap().status(), 503);
    assert_eq!(s.json(s.post("/api/auth/client-id").json(&json!({"client_id": "not a number"}))).await.0, 400);
    let (c, me) = s.json(s.post("/api/auth/client-id").json(&json!({"client_id": format!(" {CLIENT_ID} ")}))).await;
    assert!(c == 200 && me["sign_in_available"] == true);
    assert_eq!(s.state.saved_client_id(), CLIENT_ID);
    assert_eq!(sign_in(&s, &f).await.0, 200);
    assert!(DiscordOAuth::new("abc", REDIRECT, &f.net()).is_err());

    let d2 = tempfile::tempdir().unwrap();
    let s = app(&f, d2.path(), true, "Port 53134 is in use").await;
    assert_eq!(s.json(s.get("/api/auth/me")).await.1["problem"], "Port 53134 is in use");
    let (c, v) = s.json(s.post("/api/auth/start")).await;
    assert!(c == 503 && v["detail"].as_str().unwrap().contains("in use"));
}

#[test]
fn users_get_separate_settings() {
    use shard::config::{Settings, UserConfig};
    let a = UserConfig { storage_provider: "discord".into(), discord_bot_token: "A".repeat(30), discord_channel_id: "1".into(), ..Default::default() };
    let b = UserConfig::load(std::path::Path::new("does-not-exist.json"));
    assert_eq!(Settings::for_user(&a, std::path::Path::new("a")).provider, "discord");
    assert_eq!(Settings::for_user(&b, std::path::Path::new("b")).provider, "local");
    let incomplete = UserConfig { storage_provider: "discord".into(), discord_bot_token: "x".repeat(30), ..Default::default() };
    assert_eq!(incomplete.effective_provider(), "local");
}
