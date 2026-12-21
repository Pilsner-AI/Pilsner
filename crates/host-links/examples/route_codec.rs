//! JSON line adapter for the frozen Paseo route codec oracle.
use pilsner_host_links::route_frame::{
    HOST_ROUTE_OPCODE, MAX_HOST_CHANNEL_FRAME_BYTES, MAX_HOST_ROUTE_HEADER_BYTES,
    MAX_HOST_ROUTE_ID_BYTES, MAX_ROUTED_PAYLOAD_BYTES, decode, encode,
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::io::{self, BufRead, Write};

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
enum Request {
    Limits,
    Encode {
        route: String,
        payload: Vec<u8>,
    },
    Decode {
        bytes: Vec<u8>,
        view: Option<[usize; 2]>,
    },
    Boundary {
        size: usize,
    },
}

fn perform(request: Request) -> Value {
    match request {
        Request::Limits => json!({
            "opcode": HOST_ROUTE_OPCODE,
            "id": MAX_HOST_ROUTE_ID_BYTES,
            "header": MAX_HOST_ROUTE_HEADER_BYTES,
            "channel": MAX_HOST_CHANNEL_FRAME_BYTES,
            "payload": MAX_ROUTED_PAYLOAD_BYTES,
        }),
        Request::Encode { route, payload } => json!(encode(&route, &payload)),
        Request::Decode { bytes, view } => {
            let frame = match view {
                Some([start, end]) => &bytes[start..end],
                None => &bytes,
            };
            match decode(frame) {
                Some(frame) => json!({"route": frame.route_id, "payload": frame.payload}),
                None => Value::Null,
            }
        }
        Request::Boundary { size } => {
            let size = size.min(MAX_ROUTED_PAYLOAD_BYTES + 1);
            let payload = vec![0xa5; size];
            let encoded = encode("r", &payload);
            // Build a raw frame separately when the encoder rejects the payload.
            let mut rejected;
            let wire = match &encoded {
                Some(bytes) => bytes,
                None => {
                    rejected = vec![HOST_ROUTE_OPCODE, 0, 1, b'r'];
                    rejected.extend_from_slice(&payload);
                    &rejected
                }
            };
            let decoded = decode(wire).map(
                |frame| json!({"route": frame.route_id, "same_payload": frame.payload == payload}),
            );
            json!({"encoded": encoded.is_some(), "decoded": decoded})
        }
    }
}

fn main() -> anyhow::Result<()> {
    let mut output = io::BufWriter::new(io::stdout().lock());
    for line in io::stdin().lock().lines() {
        let request = serde_json::from_str(&line?)?;
        serde_json::to_writer(&mut output, &perform(request))?;
        writeln!(output)?;
    }
    output.flush()?;
    Ok(())
}
