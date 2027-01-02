use std::net::Ipv4Addr;

use labtether_agent_platform::screen::{DATA, part_head};
use tokio::net::TcpListener;
use tokio_tungstenite::accept_hdr_async;
use tokio_tungstenite::tungstenite::handshake::server::{Request as Upgrade, Response};
use tokio_tungstenite::tungstenite::protocol::Role;

use super::server::greets;
use super::*;

fn hub_at(port: u16) -> WsTransportConfig {
    WsTransportConfig {
        url: format!("ws://127.0.0.1:{port}/api/v2/agents/ws"),
        agent_token: "credential".to_owned(),
        asset_id: "nas01".to_owned(),
        hostname: "nas01".to_owned(),
        platform: "linux".to_owned(),
        capabilities: Vec::new(),
        ca_pem: None,
        strict_pq: true,
        connect_timeout: Duration::from_secs(5),
    }
}

/// The secret, the right to control and the name "alex".
const REQUEST: &str = "one-time:control:YWxleA";

/// The device with a VNC server that answered.
fn at_server(address: SocketAddr, hub_port: u16) -> RemoteView {
    let remote = RemoteView::new(None, Some(address), hub_at(hub_port));
    remote.server_answers.store(true, Ordering::Relaxed);
    remote.set_offer(remote.choose(Err(Obstacle::NoHelper)));
    assert_eq!(remote.capabilities(), [CAPABILITY]);
    remote
}

async fn listener() -> (TcpListener, u16) {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let port = listener.local_addr().expect("address").port();
    (listener, port)
}

/// Risk: a setting turns the agent into a way to other machines in the network.
#[test]
fn only_a_server_on_this_device_can_be_set() {
    for (setting, address) in [
        ("5900", "127.0.0.1:5900"),
        (" localhost:5901 ", "127.0.0.1:5901"),
        ("[::1]:5900", "[::1]:5900"),
    ] {
        let address = address.parse().expect("address");
        assert_eq!(screen_server(setting), Ok(address), "{setting}");
    }
    for setting in ["192.0.2.10:5900", "0.0.0.0:5900", "nas02:5900", "0", ""] {
        assert!(screen_server(setting).is_err(), "{setting}");
    }
}

/// Risk: the device offers its screen while something else, or nothing, answers there.
#[tokio::test]
async fn only_a_vnc_server_counts() {
    for (greeting, expected) in [
        (b"RFB 003.008\n".as_slice(), true),
        (b"SSH-2.0-OpenSSH\r\n".as_slice(), false),
    ] {
        let (server, port) = listener().await;
        tokio::spawn(async move {
            let (mut stream, _) = server.accept().await.expect("accept");
            stream.write_all(greeting).await.expect("greet");
        });
        let address = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
        assert_eq!(greets(address).await, expected);
    }
    let (server, port) = listener().await;
    drop(server);
    let address = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
    assert!(!greets(address).await);
}

/// Risk: keys do not reach the VNC server or the picture does not reach the Hub, or the
/// Hub never hears that the VNC server stopped. Or nobody at the device is told that somebody
/// sees the screen.
#[tokio::test]
async fn the_screen_and_the_hub_are_joined_until_one_ends_it() {
    let (server, server_port) = listener().await;
    let (hub, hub_port) = listener().await;
    let address = SocketAddr::from((Ipv4Addr::LOCALHOST, server_port));
    let remote = at_server(address, hub_port);
    let seen = remote.follow();
    let accept = async {
        let (stream, _) = hub.accept().await.expect("accept");
        let check = |request: &Upgrade, answer: Response| {
            assert_eq!(request.uri().path(), "/api/v2/agents/remote-view/ws");
            assert_eq!(request.headers()["authorization"], "Bearer one-time");
            Ok(answer)
        };
        accept_hdr_async(stream, check).await.expect("upgrade")
    };
    let (opened, mut hub_side) = tokio::join!(remote.open(REQUEST), accept);
    opened.expect("open");
    let (mut screen, _) = server.accept().await.expect("agent connects");

    screen.write_all(b"RFB 003.008\n").await.expect("greet");
    let picture = hub_side.next().await.expect("open").expect("message");
    assert_eq!(picture, Message::binary(b"RFB 003.008\n".to_vec()));
    assert_eq!(seen.borrow().viewers, 1);
    let key = Message::binary(vec![4, 1, 0, 0, 0, 0, 0, 97]);
    hub_side.send(key).await.expect("send");
    let mut arrived = [0; 8];
    screen.read_exact(&mut arrived).await.expect("key");
    assert_eq!(arrived, [4, 1, 0, 0, 0, 0, 0, 97]);

    drop(screen);
    let end = hub_side.next().await.expect("open").expect("message");
    assert!(matches!(end, Message::Close(_)), "{end:?}");
    assert_eq!(seen.borrow().viewers, 0);
}

/// Risk: the people at the device are told that somebody sees the screen while they are still
/// asked, or are not told once they allowed it.
#[tokio::test]
async fn a_viewer_counts_from_the_moment_that_the_screen_is_allowed() {
    let (hub, port) = listener().await;
    let stream = TcpStream::connect(("127.0.0.1", port)).await;
    let stream = HubStream::Plain(stream.expect("connect"));
    let _hub_side = hub.accept().await.expect("accept");
    let stream = WebSocketStream::from_raw_socket(stream, Role::Client, None).await;
    let (mut to_hub, _) = stream.split();
    let told = Arc::new(watch::Sender::new(Screen::default()));
    let (mut screen, from) = tokio::io::duplex(64);
    let pass = helper::pass_to_hub(from, &mut to_hub, &told);
    let person = async {
        let mut part = part_head(DATA, 4).to_vec();
        part.extend(b"RFB ");
        screen.write_all(&part).await.expect("greeting");
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(told.borrow().viewers, 0, "nobody has answered yet");
        screen.write_all(&part).await.expect("allowed");
        let mut seen = told.subscribe();
        let seen = seen.wait_for(|screen| screen.viewers == 1);
        let seen = timeout(Duration::from_secs(5), seen).await;
        assert!(seen.is_ok_and(|seen| seen.is_ok()));
        drop(screen);
    };
    let (reason, ()) = tokio::join!(pass, person);
    assert_eq!((reason, told.borrow().viewers), (None, 0));
}

/// Risk: a person waits for a screen that cannot come.
#[tokio::test]
async fn a_stopped_server_is_named_and_not_offered_any_more() {
    let (server, port) = listener().await;
    drop(server);
    let address = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
    let remote = at_server(address, port);
    let refusal = remote.open(REQUEST).await.expect_err("nothing there");
    assert_eq!(refusal, "The VNC server on this device does not answer.");
    assert!(remote.capabilities().is_empty());
}

/// Risk: the screen of a device opens although its settings say that a person there has to allow
/// it, or that it stays closed.
#[test]
fn a_mistake_in_the_setting_leaves_the_screen_closed() {
    assert_eq!(OwnScreen::read(" Ask "), Ok(Some(OwnScreen::Ask)));
    assert_eq!(OwnScreen::read("on"), Ok(Some(OwnScreen::On)));
    assert_eq!(OwnScreen::read("off"), Ok(None));
    for setting in ["true", "aks", "1"] {
        assert!(OwnScreen::read(setting).is_err(), "{setting}");
    }
}

/// Risk: the Hub offers a screen that cannot be shown, or a refusal at the device leads to the
/// VNC server beside it.
#[test]
fn the_vnc_server_shows_the_screen_only_when_the_agent_cannot() {
    let address = SocketAddr::from((Ipv4Addr::LOCALHOST, 5900));
    let on = Some(OwnScreen::On);
    let both = RemoteView::new(on, Some(address), hub_at(1));
    both.server_answers.store(true, Ordering::Relaxed);
    let nobody = Err(Obstacle::Nobody);
    assert_eq!(both.choose(Ok(false)), Offer::Own(OwnScreen::On));
    assert_eq!(both.choose(Ok(true)), Offer::Own(OwnScreen::Ask));
    assert_eq!(both.choose(nobody), Offer::Server(address));
    let alone = RemoteView::new(on, None, hub_at(1));
    alone.set_offer(alone.choose(nobody));
    assert_eq!(alone.capabilities(), ["remote_view.nobody"]);
}

/// Risk: a request in which a part is missing opens the screen with the right to control, or a
/// name writes over the question that the person at the device reads.
#[test]
fn a_request_has_a_secret_a_mode_and_a_name() {
    let request = Request::read("s3cret:view:YQpsZXg").expect("complete");
    assert_eq!((request.secret, request.control), ("s3cret", false));
    assert_eq!(request.person, "alex");
    for text in [
        "s3cret",
        "s3cret:view",
        "s3cret:all:YWxleA",
        ":view:YWxleA",
        "s:view:",
    ] {
        assert!(Request::read(text).is_none(), "{text}");
    }
}
