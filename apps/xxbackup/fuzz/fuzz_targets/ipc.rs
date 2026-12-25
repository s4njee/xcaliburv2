//! What a client sends to xxbackupd, what the daemon answers, and the requests for jobs in there.
#![no_main]

use libfuzzer_sys::fuzz_target;
use xb_proto::{Call, Line, Message, read_line};

fuzz_target!(|bytes: &[u8]| {
    let mut input = bytes;
    while let Ok(Some(line)) = read_line::<Message>(&mut input) {
        let Ok(message) = line else { continue };
        let text = serde_json::to_vec(&message).unwrap();
        // Not that both are equal: the last digit of a long number can change.
        serde_json::from_slice::<Message>(&text).unwrap();
        match message.call {
            Call::Start { request } => {
                let _ = serde_json::from_value::<xb_core::job::Request>(request)
                    .map(|request| request.validate());
            }
            Call::Answer { answer, .. } => {
                let _ = serde_json::from_value::<xb_core::job::Answer>(answer);
            }
            _ => {}
        }
    }
    let mut input = bytes;
    while let Ok(Some(_)) = read_line::<Line>(&mut input) {}
});
