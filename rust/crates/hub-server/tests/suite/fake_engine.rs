//! A Docker API that makes, replaces and removes containers, and writes logs.
//!
//! The name of an image decides what happens: `gone` cannot be pulled, `busy` finds its port
//! taken, and a newer `flaky` stops at once.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard};

use axum::body::{Body, Bytes};
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde_json::{Value, json};

use crate::fake_docker::FakeDocker;

#[derive(Clone)]
pub struct Item {
    pub id: String,
    pub name: String,
    pub body: Value,
    image_id: String,
    pub running: bool,
}

#[derive(Default)]
struct World {
    containers: Vec<Item>,
    /// ID of each image by its name.
    images: HashMap<String, String>,
    /// `(image:tag, x-registry-auth header)` recorded on each pull.
    pull_auth_headers: Vec<(String, Option<String>)>,
    last: u8,
}

#[derive(Clone, Default)]
pub struct Engine(Arc<Mutex<World>>);

struct Refused(StatusCode, String);

impl IntoResponse for Refused {
    fn into_response(self) -> Response {
        (self.0, Json(json!({"message": self.1}))).into_response()
    }
}

type Answer = Result<Response, Refused>;

fn refuse(status: StatusCode, message: &str) -> Refused {
    Refused(status, message.to_owned())
}

/// A value of the query, decoding `%2F` and `%3A` for namespaced image references.
fn asked(uri: &Uri, key: &str) -> String {
    let mut pairs = uri.query().unwrap_or_default().split('&');
    let found = pairs.find_map(|pair| pair.strip_prefix(key)?.strip_prefix('='));
    found
        .unwrap_or_default()
        .replace("%2F", "/")
        .replace("%2f", "/")
        .replace("%3A", ":")
        .replace("%3a", ":")
}

fn hex(number: u8) -> String {
    format!("{number:02x}").repeat(32)
}

impl World {
    fn next(&mut self) -> String {
        self.last += 1;
        hex(self.last)
    }

    fn find(&mut self, id: &str) -> Result<&mut Item, Refused> {
        let found = self.containers.iter_mut().find(|item| item.id == id);
        found.ok_or_else(|| refuse(StatusCode::NOT_FOUND, "No such container"))
    }
}

impl Engine {
    fn world(&self) -> MutexGuard<'_, World> {
        self.0.lock().expect("world")
    }

    pub fn containers(&self) -> Vec<Item> {
        self.world().containers.clone()
    }

    pub fn pull_auth_headers(&self) -> Vec<(String, Option<String>)> {
        self.world().pull_auth_headers.clone()
    }

    /// A container that runs an image which the registry has a newer version of.
    pub fn add_running(&self, name: &str, image: &str, labels: Value) -> String {
        self.add_with_state(name, image, labels, true)
    }

    /// A stopped container, used to seed interrupted-swap crash states.
    pub fn add_stopped(&self, name: &str, image: &str, labels: Value) -> String {
        self.add_with_state(name, image, labels, false)
    }

    fn add_with_state(&self, name: &str, image: &str, labels: Value, running: bool) -> String {
        let mut world = self.world();
        let (id, image_id) = (world.next(), format!("sha256:{}", world.next()));
        world.images.insert(image.to_owned(), image_id.clone());
        world.containers.push(Item {
            id: id.clone(),
            name: name.to_owned(),
            body: json!({"Image": image, "Env": ["TOKEN=s3cret"], "Labels": labels}),
            image_id,
            running,
        });
        id
    }

    /// Somebody builds another image with this name, and Docker drops the old one.
    pub fn build(&self, image: &str) {
        let mut world = self.world();
        let id = format!("sha256:{}", world.next());
        world.images.insert(image.to_owned(), id);
    }

    pub async fn start(&self) -> FakeDocker {
        let version = json!({"Version": "29.0.0", "ApiVersion": "1.52"});
        let routes = Router::new()
            .route("/version", get(|| async { Json(version) }))
            .route("/containers/json", get(list))
            .route("/containers/create", post(create))
            .route("/containers/{id}", axum::routing::delete(remove))
            .route("/containers/{id}/json", get(inspect))
            .route("/containers/{id}/logs", get(logs))
            .route("/containers/{id}/rename", post(rename))
            .route("/containers/{id}/{action}", post(act))
            .route("/images/create", post(pull))
            .route("/images/{*rest}", get(image))
            .with_state(self.clone());
        FakeDocker::serving(routes, false).await
    }
}

async fn list(State(engine): State<Engine>) -> Json<Value> {
    let all = engine.containers();
    let all = all.iter().map(|item| {
        let state = if item.running { "running" } else { "exited" };
        json!({"Id": item.id, "Names": [format!("/{}", item.name)], "Image": item.body["Image"],
            "ImageID": item.image_id, "State": state, "Status": state, "Created": 1_700_000_000,
            "Ports": [], "Labels": item.body["Labels"].as_object().cloned().unwrap_or_default()})
    });
    Json(all.collect())
}

async fn create(State(engine): State<Engine>, uri: Uri, Json(body): Json<Value>) -> Answer {
    let mut world = engine.world();
    let name = asked(&uri, "name");
    if let Some(taken) = world.containers.iter().find(|item| item.name == name) {
        let message = format!(
            "Conflict. The container name \"/{name}\" is already in use by container \"{}\".",
            taken.id
        );
        return Err(refuse(StatusCode::CONFLICT, &message));
    }
    let image = body["Image"].as_str().unwrap_or_default();
    let image_id = world.images.get(image).cloned();
    let image_id = image_id.ok_or_else(|| refuse(StatusCode::NOT_FOUND, "No such image"))?;
    let id = world.next();
    world.containers.push(Item {
        id: id.clone(),
        name,
        body,
        image_id,
        running: false,
    });
    Ok((StatusCode::CREATED, Json(json!({"Id": id, "Warnings": []}))).into_response())
}

async fn remove(State(engine): State<Engine>, Path(id): Path<String>) -> Answer {
    let mut world = engine.world();
    world.find(&id)?;
    world.containers.retain(|item| item.id != id);
    Ok(StatusCode::NO_CONTENT.into_response())
}

async fn inspect(State(engine): State<Engine>, Path(id): Path<String>) -> Answer {
    let mut world = engine.world();
    let item = world.find(&id)?.clone();
    let status = if item.running { "running" } else { "exited" };
    let config = json!({"Image": item.body["Image"], "Env": item.body["Env"],
        "Labels": item.body["Labels"], "Tty": false});
    Ok(Json(
        json!({"Id": item.id, "Name": format!("/{}", item.name), "Image": item.image_id,
            "State": {"Status": status, "Running": item.running, "Paused": false,
                "Restarting": false, "OOMKilled": false, "ExitCode": i32::from(!item.running),
                "Error": "", "StartedAt": "", "FinishedAt": ""},
            "Config": config, "HostConfig": item.body["HostConfig"], "Mounts": []}),
    )
    .into_response())
}

async fn rename(State(engine): State<Engine>, Path(id): Path<String>, uri: Uri) -> Answer {
    engine.world().find(&id)?.name = asked(&uri, "name");
    Ok(StatusCode::NO_CONTENT.into_response())
}

async fn act(State(engine): State<Engine>, Path((id, action)): Path<(String, String)>) -> Answer {
    let mut world = engine.world();
    let newest_flaky = world.images.get("flaky:1").cloned();
    let item = world.find(&id)?;
    if item.body["Image"] == "busy:1" {
        let message = format!(
            "driver failed programming external connectivity on endpoint {} ({}): Bind for \
             0.0.0.0:8080 failed: port is already allocated",
            item.name,
            hex(0xa1)
        );
        return Err(refuse(StatusCode::INTERNAL_SERVER_ERROR, &message));
    }
    // The old one of an update keeps running, and the new one stops at once.
    let is_new = item.name == "flaky" && newest_flaky.as_ref() == Some(&item.image_id);
    item.running = action != "stop" && !is_new;
    Ok(StatusCode::NO_CONTENT.into_response())
}

async fn pull(State(engine): State<Engine>, headers: HeaderMap, uri: Uri) -> String {
    let mut world = engine.world();
    let name = format!("{}:{}", asked(&uri, "fromImage"), asked(&uri, "tag"));
    let auth = headers
        .get("x-registry-auth")
        .and_then(|value| value.to_str().ok())
        .map(str::to_owned);
    world.pull_auth_headers.push((name.clone(), auth));
    if name == "gone:1" {
        // Docker has answered 200 by the time that it hears this from the registry.
        let error = "manifest for gone:1 not found";
        return json!({"errorDetail": {"message": error}, "error": error}).to_string();
    }
    let id = format!("sha256:{}", world.next());
    world.images.insert(name, id);
    "{\"status\":\"Pulling fs layer\",\"id\":\"a\"}\n{\"status\":\"Pull complete\",\"id\":\"a\"}\n"
        .to_owned()
}

async fn image(State(engine): State<Engine>, Path(rest): Path<String>) -> Answer {
    let Some(name) = rest.strip_suffix("/json") else {
        return Err(refuse(StatusCode::NOT_FOUND, "No such image"));
    };
    let world = engine.world();
    let by_id = world.images.values().find(|id| **id == name);
    let id = world.images.get(name).or(by_id);
    let id = id.ok_or_else(|| refuse(StatusCode::NOT_FOUND, "No such image"))?;
    Ok(Json(json!({"Id": id, "Config": {}})).into_response())
}

/// Two lines, and then nothing more while the container runs.
async fn logs(State(engine): State<Engine>, Path(id): Path<String>) -> Answer {
    engine.world().find(&id)?;
    let mut piece = Vec::new();
    for text in ["ready", "listening"] {
        let line = format!("2026-11-02T10:00:00.000000001Z {text}\n");
        let size = u32::try_from(line.len()).expect("size");
        piece.extend([1, 0, 0, 0]);
        piece.extend(size.to_be_bytes());
        piece.extend(line.bytes());
    }
    let first = futures_util::stream::once(async { Ok::<_, std::io::Error>(Bytes::from(piece)) });
    let open = futures_util::StreamExt::chain(first, futures_util::stream::pending());
    Ok(Body::from_stream(open).into_response())
}
