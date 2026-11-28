//! What Claude is handed of the files the user attaches to a message, as T3 Code hands them.

use crate::attachments::Attached;
use serde_json::{Value, json};

/// The most of a Claude session's requests, in bytes, that images handed to Claude inline may take, as T3 Code keeps
/// it: Base64 adds a third to an image, and the Messages API takes requests of up to 32 MB.
pub const INLINE_BYTES: u64 = 28 * 1024 * 1024;

/// The content of a user message for Claude, as T3 Code makes it, from `text`, the content Claude is to be given for
/// the message's text, which points Claude to every file `attached` to it, as [`with_paths`](crate::attachments::with_paths)
/// writes it, and may end in a skill for Claude Code to run: `text` as it is where nothing is attached, and else
/// its blocks with each image of a type Claude takes inline before the last of them, as Claude Code runs a skill only
/// where it starts the last block, while the session's requests have room for it, by `used`, which counts what the
/// session has been sent. An image of a type Claude does not take fails the message, as in T3 Code.
pub async fn content(text: Value, attached: &[Attached], used: &mut u64) -> Result<Value, String> {
    if attached.is_empty() {
        *used += json_size(&text);
        return Ok(text);
    }
    let mut blocks = match text {
        Value::Array(blocks) => blocks,
        text => vec![json!({"type": "text", "text": text})],
    };
    let mut used_now = *used + json_size(&json!(blocks));
    let mut images = Vec::new();
    for file in attached.iter().filter(|file| file.is_image()) {
        if !file.is_native_image() {
            return Err(format!(
                "Claude does not take images of the type {}, so this message was not sent.",
                file.media_type
            ));
        }
        // What Base64 makes of the image, and its block.
        let size = 4 * file.size.div_ceil(3) + 128;
        if used_now + size > INLINE_BYTES {
            continue;
        }
        used_now += size;
        let source = json!({"type": "base64", "media_type": file.essence(), "data": file.base64().await?});
        images.push(json!({"type": "image", "source": source}));
    }
    let last = blocks.pop();
    blocks.extend(images.into_iter().chain(last));
    *used = used_now;
    Ok(Value::Array(blocks))
}

fn json_size(value: &Value) -> u64 {
    serde_json::to_vec(value).map_or(0, |bytes| bytes.len() as u64)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::attachments::tests::{PIXELS, image, pointed};
    use crate::store::tests::TestDirectory;
    use nullcode_protocol::Bytes;

    #[tokio::test]
    async fn an_image_attached_goes_to_claude_inline_before_the_text_that_points_to_it() {
        let directory = TestDirectory::new();
        let image = image(&directory);
        let mut used = 0;

        let content = content(json!(pointed(&image)), std::slice::from_ref(&image), &mut used).await.unwrap();

        let source = json!({"type": "base64", "media_type": "image/png", "data": Bytes(PIXELS.to_vec()).base64()});
        let text = json!({"type": "text", "text": pointed(&image)});
        assert_eq!(content, json!([{"type": "image", "source": source}, text]));
    }
}
