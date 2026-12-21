// SPDX-License-Identifier: Apache-2.0
use super::*;

fn envelope(kind: u8, flags: u8, data: &[u8]) -> Frame {
    let mut frame = vec![OPCODE, VERSION, kind, flags];
    frame.extend_from_slice(data);
    Frame::Binary(frame.into())
}

async fn roundtrip(framing: Framing, logical: Frame) {
    let mut decoded = None;
    let mut receiver = Decoder::new(framing);
    for frame in framing.encode(logical.clone()).await.unwrap() {
        assert!(!framing.chunking || frame.len() <= PHYSICAL_BYTES);
        receiver.push(frame).unwrap();
        if let Some(frame) = receiver.take().await.unwrap() {
            assert!(decoded.replace(frame).is_none());
        }
    }
    assert_eq!(decoded, Some(logical));
    receiver.finish().unwrap();
}

#[tokio::test]
async fn raw_chunked_and_encoded_modes_roundtrip_independently() {
    for framing in [
        Framing::default(),
        Framing {
            chunking: true,
            deflate: false,
        },
        Framing {
            chunking: false,
            deflate: true,
        },
        Framing {
            chunking: true,
            deflate: true,
        },
    ] {
        roundtrip(
            framing,
            Frame::Text("abcd\u{1f331}".repeat(PHYSICAL_BYTES / 4)),
        )
        .await;
        roundtrip(
            framing,
            Frame::Binary(Bytes::from_static(&[0x9f, 0, 255, 5])),
        )
        .await;
        roundtrip(framing, Frame::Text(String::new())).await;
    }
    let framing = Framing {
        chunking: true,
        deflate: false,
    };
    let chunks: Vec<_> = framing
        .encode(Frame::Binary(Bytes::from(vec![0; PHYSICAL_BYTES])))
        .await
        .unwrap()
        .collect();
    assert_eq!(chunks.len(), 1);
    assert_eq!(chunks[0].len(), PHYSICAL_BYTES);
}

#[tokio::test]
async fn decodes_frozen_raw_deflate_and_keeps_routed_encoding_opaque() {
    let framing = Framing {
        chunking: false,
        deflate: true,
    };
    let deflate_hello = [0xcb, 0x48, 0xcd, 0xc9, 0xc9, 0x07, 0x00];
    let mut decoder = Decoder::new(framing);
    decoder
        .push(envelope(0, START | END | ENCODED, &deflate_hello))
        .unwrap();
    assert_eq!(
        decoder.take().await.unwrap(),
        Some(Frame::Text("hello".into()))
    );
    let mut route = vec![0x30, 0, 1, b'x', OPCODE, VERSION, 1, START | END | ENCODED];
    route.resize(4096, 0);
    let frame = Frame::Binary(route.into());
    assert_eq!(
        framing
            .encode(frame.clone())
            .await
            .unwrap()
            .collect::<Vec<_>>(),
        [frame]
    );
}

#[tokio::test]
async fn malformed_sequences_truncated_streams_and_utf8_are_refused() {
    let negotiated = Framing {
        chunking: true,
        deflate: true,
    };
    for frame in [
        envelope(0, END, b"a"),
        envelope(2, START, b"a"),
        envelope(0, START | 128, b"a"),
        envelope(0, START, b""),
    ] {
        assert!(Decoder::new(negotiated).push(frame).is_err());
    }
    assert!(
        Decoder::new(Framing::default())
            .push(envelope(0, START | END | ENCODED, b"a"))
            .is_err()
    );
    assert!(
        Decoder::new(Framing {
            chunking: false,
            deflate: true
        })
        .push(envelope(0, START, b"a"))
        .is_err()
    );
    for next in [
        Frame::Text("interrupted".into()),
        envelope(1, END, b"b"),
        envelope(0, START, b"b"),
        envelope(0, END | ENCODED, b"b"),
    ] {
        let mut decoder = Decoder::new(negotiated);
        decoder.push(envelope(0, START, b"a")).unwrap();
        assert!(decoder.push(next.clone()).is_err());
        assert_eq!(decoder.take().await.unwrap(), None);
        assert!(decoder.finish().is_err());
        assert!(decoder.push(next).is_err());
    }
    let mut decoder = Decoder::new(negotiated);
    decoder.push(envelope(0, START | END, &[255])).unwrap();
    assert!(decoder.take().await.is_err());
    let mut decoder = Decoder::new(negotiated);
    decoder
        .push(envelope(0, START | END, b"\xef\xbb\xbf\xef\xbb\xbftext"))
        .unwrap();
    assert_eq!(
        decoder.take().await.unwrap(),
        Some(Frame::Text("\u{feff}text".into()))
    );

    let expected = [0; 4096];
    let compressed = compress(&expected).unwrap().unwrap();
    assert_eq!(decompress(&compressed, 4096).unwrap(), expected);
    assert!(decompress(&compressed, 4095).is_err());
    assert!(decompress(&compressed[..compressed.len() - 1], 4096).is_err());
    assert!(decompress(&[compressed.as_ref(), b"extra"].concat(), 4096).is_err());
}

#[tokio::test]
async fn cancelled_take_reuses_pending_decode_job() {
    let mut decoder = Decoder::new(Framing::default());
    let (resume, pending) = tokio::sync::oneshot::channel();
    decoder.pending = Some(Pending::Job(tokio::spawn(async move {
        pending.await.unwrap();
        Ok(Frame::Text("completed".into()))
    })));
    decoder.needs_take = true;
    tokio::select! {
        biased;
        _ = decoder.take() => panic!("job must still be waiting"),
        _ = std::future::ready(()) => {}
    }
    assert!(decoder.push(Frame::Text(String::new())).is_err());
    resume.send(()).unwrap();
    assert_eq!(
        decoder.take().await.unwrap(),
        Some(Frame::Text("completed".into()))
    );
    decoder.finish().unwrap();
}
