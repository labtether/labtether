# labtether-protocol

The JSON messages between the Hub and its agents. No async and no input or
output: `cargo xtask verify-workspace` enforces that.

```rust
use labtether_protocol::{HeartbeatData, MSG_HEARTBEAT, Message};

let heartbeat = HeartbeatData { asset_id: "nas01".into(), ..Default::default() };
let message = Message::with_data(MSG_HEARTBEAT, "abc-123", &heartbeat)?;
let text = serde_json::to_string(&message)?;

let received: Message = serde_json::from_str(&text)?;
let payload: HeartbeatData = received.decode()?;
```

An empty list or map is written as `[]` or `{}`, and `null` is read as empty.
A `null` in place of text, a number or a boolean is an error.

`tests/conformance.rs` runs the fixtures in `testdata/conformance/`. An agent
updates after its Hub, so both must read the messages of the other version. A
change to a fixture is a change to the protocol.
