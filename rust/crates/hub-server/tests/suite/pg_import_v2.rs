//! The move of a LabTether 2.0 Hub into an empty database.

use std::sync::Arc;
use std::time::Duration;

use data_encoding::{BASE64, HEXLOWER};
use http::{Method, StatusCode};
use labtether_hub_db::PostgresStore;
use labtether_hub_db::pg_test_db::TestPgDb;
use labtether_hub_server::data_key::DataKey;
use labtether_hub_server::device_token::device_token;
use labtether_hub_server::import_v2::{ImportSettings, run_import};
use labtether_hub_server::{AppState, HealthcheckConfig, TestHub};
use labtether_pq_crypto::SealKey;
use labtether_protocol::HeartbeatData;
use serde_json::{Value, json};
use sqlx::AssertSqlSafe;

use crate::http_calls::call;

const HUB_TOKEN: &str = "hub-api-token";
const OLD_KEY: [u8; 32] = [3; 32];
const NEW_KEY: [u8; 32] = [4; 32];
const API_KEY: &str = "lt_abcd_made_up_key";
const HOOK_SECRET: &str = "made-up-hook-secret";
const LINK_SECRET: &str = "made-up-token-secret";

fn sha256(text: &str) -> Vec<u8> {
    let digest = aws_lc_rs::digest::digest(&aws_lc_rs::digest::SHA256, text.as_bytes());
    digest.as_ref().to_vec()
}

/// Encrypts as LabTether 2.0 does, for the record with this ID.
fn sealed_by_2_0(place: &str, secret: &str) -> String {
    let key = SealKey::from_bytes(OLD_KEY).expect("key");
    let sealed = key.seal(place.as_bytes(), secret.as_bytes()).expect("seal");
    format!("v2:{}", BASE64.encode(&sealed[1..]))
}

/// An empty test database and a database of a 2.0 Hub, or nothing without a server.
async fn databases(tag: &str) -> Option<(TestPgDb, TestPgDb)> {
    let Some(new) = TestPgDb::from_env(&format!("{tag}_new"))
        .await
        .expect("test db")
    else {
        eprintln!("skipping: LABTETHER_TEST_DATABASE_URL is not set");
        return None;
    };
    new.store().pool().close().await;
    let old = TestPgDb::from_env(&format!("{tag}_old")).await;
    let old = old.expect("test db").expect("same server");
    let scope = HEXLOWER.encode(&sha256("col-1")[..16]);
    let tables = include_str!("old_hub.sql")
        .replace("SCOPE", &scope)
        .replace("KEY_HASH", &HEXLOWER.encode(&sha256(API_KEY)));
    run(&old, "DROP SCHEMA public CASCADE; CREATE SCHEMA public").await;
    run(&old, &tables).await;
    let check = sealed_by_2_0(
        "system_settings:encryption_key_check",
        "labtether-encryption-key-check-v1",
    );
    for change in [
        format!(
            "INSERT INTO system_settings VALUES ('encryption_key_check', '{{\"ciphertext\": \"{check}\"}}')"
        ),
        format!(
            "UPDATE webhooks SET secret_ciphertext = '{}'",
            sealed_by_2_0("hook-1", HOOK_SECRET)
        ),
        format!(
            "UPDATE credential_profiles SET secret_ciphertext = '{}' WHERE id = 'cred-1'",
            sealed_by_2_0("cred-1", LINK_SECRET)
        ),
    ] {
        run(&old, &change).await;
    }
    Some((old, new))
}

async fn run(db: &TestPgDb, sql: &str) {
    let done = sqlx::raw_sql(AssertSqlSafe(sql.to_owned()));
    done.execute(db.store().pool()).await.expect("old database");
}

fn settings(old: &TestPgDb, new: &TestPgDb, check: bool) -> ImportSettings {
    ImportSettings {
        old_url: old.database_url().to_owned(),
        old_password: None,
        old_key: BASE64.encode(&OLD_KEY),
        new_url: new.database_url().to_owned(),
        check,
    }
}

async fn import(given: ImportSettings) -> Result<String, String> {
    let key = || DataKey::parse(&BASE64.encode(&NEW_KEY));
    run_import(given, key)
        .await
        .map(|report| report.to_string())
}

async fn start(url: &str) -> TestHub {
    let pg = PostgresStore::connect_and_migrate(url).await.expect("open");
    let state = AppState::with_postgres(Arc::new(pg), HUB_TOKEN, "shared", false, false);
    state.key().set(DataKey::parse(&BASE64.encode(&NEW_KEY)));
    state.hydrate_from_postgres().await.expect("load");
    TestHub::start_with_state(state).await
}

async fn get(hub: &TestHub, path: &str) -> Value {
    let (status, answer) = call(hub, HUB_TOKEN, Method::GET, path, None).await;
    assert_eq!(status, StatusCode::OK, "{path}: {answer}");
    answer
}

/// The records of a list answer, with or without a frame around them.
fn list(answer: &Value) -> Vec<Value> {
    let framed = || answer.as_object()?.values().find_map(Value::as_array);
    let found = answer.as_array().or_else(framed);
    found.cloned().unwrap_or_default()
}

/// Risks: the move drops something without a word, a secret gets into the output, nobody can
/// sign in, a device loses its name, group or history, or somebody who only knows the name
/// of a moved device takes it over.
#[tokio::test]
async fn a_2_0_hub_moves_with_its_people_devices_and_history() {
    let Some((old, new)) = databases("imp_all").await else {
        return;
    };
    let check = import(settings(&old, &new, true)).await.expect("check");
    let report = import(settings(&old, &new, false)).await.expect("import");
    let as_done = check
        .replace("Will not move:", "Not moved:")
        .replace("Will move:", "Moved:");
    let lines = |text: &str| -> Vec<String> { text.lines().map(str::to_owned).collect() };
    let (promised, done) = (lines(&as_done), lines(&report));
    assert_eq!(promised[..promised.len() - 1], done[..done.len() - 1]);
    for named in [
        "Moved: 2 (Owner, sso-viewer)",
        "Not moved: 1 (nas only)",
        "Not moved: 1 (Name lookup)",
        "Not moved: 1 (Log errors)",
        "Not moved: 1 (Berlin)",
        "single sign-on",
        "notification channels: 2 (Chat hook = webhook, Family mail = email)",
        "saved sign-ins: 1 (ssh login)",
        "something new: 2",
        "asset.created",
        "Moved: 2 (lab, LAB 2)",
        "lab has the same address.",
        "A token ID looks like",
        // What a person has to do again, with the names.
        "Add the connection on the Settings page: no token",
        "Edit the connection on the Settings page and confirm its certificate: LAB 2",
        "Install the v3 agent, each with its own token: Big NAS, web01",
        "Turn on two-factor sign-in on the Security page, each for their own account: Owner",
        "Add the notification channel on the Settings page: Family mail",
        "Add the webhook on the Webhooks page: Chat hook",
        "Set up single sign-on on the Security page",
    ] {
        assert!(report.contains(named), "{named} is missing in:\n{report}");
    }
    for secret in [
        HOOK_SECRET,
        LINK_SECRET,
        "$2a$",
        "v2:",
        &BASE64.encode(&OLD_KEY),
    ] {
        assert!(!report.contains(secret), "{report}");
    }

    let hub = start(new.database_url()).await;
    let login = json!({"username": "owner", "password": "abc123xyz"});
    let (status, _) = call(&hub, "", Method::POST, "/api/v2/auth/login", Some(login)).await;
    assert_eq!(status, StatusCode::OK);
    let login = json!({"username": "sso-viewer", "password": "moved:no-password"});
    let (status, _) = call(&hub, "", Method::POST, "/api/v2/auth/login", Some(login)).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let (status, _) = call(&hub, API_KEY, Method::GET, "/api/v2/nodes", None).await;
    assert_eq!(status, StatusCode::OK);

    for (path, count, text) in [
        ("/api/v2/groups", 2, "Rack"),
        ("/api/v2/edges", 1, "depends_on"),
        ("/api/v2/web-services", 1, "Wiki"),
        ("/api/v2/synthetic-checks", 1, "Wiki answers"),
        ("/api/v2/alerts/rules", 3, "Rack CPU (Big NAS)"),
        ("/api/v2/alerts/silences", 1, "Rebuild"),
        ("/api/v2/actions", 1, "systemctl restart wiki"),
        ("/api/v2/schedules", 1, "0 3 * * *"),
        ("/api/v2/webhooks", 1, "alert.opened"),
    ] {
        let answer = get(&hub, path).await;
        assert!(answer.to_string().contains(text), "{path}: {answer}");
        assert_eq!(list(&answer).len(), count, "{path}: {answer}");
    }
    // What the Services page shows and opens.
    let service = &list(&get(&hub, "/api/v2/web-services").await)[0];
    assert_eq!(service["url"], "https://192.0.2.20/wiki", "{service}");
    assert_eq!(service["category"], "Productivity", "{service}");
    assert_eq!(service["host_asset_id"], "web01", "{service}");

    let access = hub.state.access();
    let taken = access.admit("shared", "nas01").await;
    assert_eq!(
        taken.expect_err("not without its token").code,
        "has_own_key"
    );
    let body = Some(json!({"label": "any device"}));
    let path = "/api/v2/enrollment/tokens";
    let (_, open) = call(&hub, HUB_TOKEN, Method::POST, path, body).await;
    let open = open["token"].as_str().expect("token");
    assert!(access.admit(open, "nas01").await.is_err());
    let here = HealthcheckConfig {
        url: hub.base_url(),
        ca_cert_path: None,
        own_cert_path: None,
        strict_pq: false,
        timeout: Duration::from_secs(5),
    };
    let typo = device_token(&here, HUB_TOKEN, "nas10").await;
    assert_eq!(
        typo.expect_err("typo"),
        "The Hub has no device with the ID nas10."
    );
    let own = device_token(&here, HUB_TOKEN, "nas01").await;
    let own = own.expect("token");
    assert!(access.admit(&own, "web01").await.is_err());
    let credential = access.admit(&own, "nas01").await.expect("own token");
    let credential = credential.expect("credential").0;
    assert_eq!(access.admit(&credential, "nas01").await, Ok(None));

    let path = "/api/v2/agents/heartbeat";
    let beat = HeartbeatData {
        asset_id: "nas01".to_owned(),
        name: "nas01".to_owned(),
        ..Default::default()
    };
    let beat = serde_json::to_value(beat).expect("heartbeat");
    let (status, answer) = call(&hub, &credential, Method::POST, path, Some(beat)).await;
    assert!(status.is_success(), "{status} {answer}");
    let nodes = list(&get(&hub, "/api/v2/nodes").await);
    let same: Vec<&Value> = nodes
        .iter()
        .filter(|it| it["asset_id"] == "nas01")
        .collect();
    assert_eq!(same.len(), 1, "{nodes:?}");
    assert_eq!(same[0]["name"], "Big NAS");
    drop(hub);

    let pg = PostgresStore::connect_and_migrate(new.database_url())
        .await
        .expect("open");
    let counts = "SELECT (SELECT count(*) FROM audit_chain WHERE action = 'asset.updated' \
         AND actor = 'Owner'), (SELECT count(*) FROM metric_points WHERE asset_id = 'nas01' \
         AND metric = 'cpu_percent' AND value = 42), (SELECT count(*) FROM log_entries)";
    let counts: (i64, i64, i64) = sqlx::query_as(counts)
        .fetch_one(pg.pool())
        .await
        .expect("counts");
    assert_eq!(counts, (4_500, 1, 1));
    let hooks = &labtether_hub_server::PgHubRepos::from_store(&pg).secrets;
    let id = format!("link-{}", &HEXLOWER.encode(&sha256("col-1"))[..16]);
    let saved = hooks.get_secret("connection", &id).await;
    let saved = saved.expect("query").expect("saved").ciphertext;
    let key = DataKey::parse(&BASE64.encode(&NEW_KEY));
    let opened = key.open("connection", &id, &saved);
    assert_eq!(opened.as_deref(), Some(LINK_SECRET));
    let known = format!("proxmox:{id}:qemu:201");
    assert!(nodes.iter().any(|it| it["asset_id"] == known), "{nodes:?}");
    pg.pool().close().await;
    old.cleanup().await;
    new.cleanup().await;
}

/// Risks: the import mixes two Hubs, reads secrets with a wrong key and saves garbage, or
/// leaves half of a Hub behind.
#[tokio::test]
async fn an_import_that_cannot_work_changes_nothing() {
    let Some((old, new)) = databases("imp_no").await else {
        return;
    };
    let good = settings(&old, &new, false);
    let refused = |change: fn(&mut ImportSettings, &ImportSettings)| {
        let mut given = good.clone();
        change(&mut given, &good);
        import(given)
    };
    let wrong_key = refused(|given, _| given.old_key = BASE64.encode(&[9; 32])).await;
    let not_old = refused(|given, good| given.old_url.clone_from(&good.new_url)).await;
    let not_new = refused(|given, good| given.new_url.clone_from(&good.old_url)).await;
    run(&old, "DELETE FROM schema_migrations WHERE version = 113").await;
    let too_old = import(good.clone()).await;
    run(&old, "UPDATE schema_migrations SET name = 'other'").await;
    let unknown = import(good.clone()).await;
    let steps = "DELETE FROM schema_migrations; \
         INSERT INTO schema_migrations VALUES (1, 'core_schema'), (113, 'ssh_host_key_pins')";
    run(&old, steps).await;
    run(&old, "ALTER TABLE users DROP CONSTRAINT users_pkey").await;
    let half_restored = import(good.clone()).await;
    run(&old, "ALTER TABLE users ADD PRIMARY KEY (id)").await;
    // The last thing that is written cannot be saved.
    run(&old, "UPDATE log_events SET source = NULL").await;
    let halfway = import(good.clone()).await;
    for (answer, words) in [
        (wrong_key, "not the encryption key of the old Hub"),
        (not_old, "database of a v3 Hub"),
        (not_new, "database of an old Hub"),
        (too_old, "older than LabTether 2.0"),
        (unknown, "does not hold a LabTether 2.0 Hub"),
        (half_restored, "The old database is not complete"),
        (halfway, "old database"),
    ] {
        let answer = answer.expect_err(words);
        assert!(answer.contains(words), "{answer}");
    }

    // Everything before is only true if the new database is still empty now.
    run(&old, "UPDATE log_events SET source = 'journal'").await;
    import(good.clone()).await.expect("import");
    for check in [true, false] {
        let again = import(settings(&old, &new, check)).await;
        let again = again.expect_err("filled");
        assert!(
            again.contains("The new Hub is not empty: it has"),
            "{again}"
        );
    }
    old.cleanup().await;
    new.cleanup().await;
}
