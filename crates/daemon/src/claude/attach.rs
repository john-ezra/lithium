use crate::attachments::{Attached, Piece, placed};
use serde_json::{Value, json};
use std::collections::HashMap;

/// Across a session's requests. Base64 adds a third to an image, and the Messages API takes requests of up to 32 MB.
pub const INLINE_BYTES: u64 = 28 * 1024 * 1024;

/// An image the text places goes there, as [`placed`] says, and each other one before the last block, since Claude
/// Code runs a skill only where it starts the last block, or after that block where it is the one that places images.
/// The last of the blocks a skill made is left whole, and an image it alone places goes before it. `used` counts what
/// the session has been sent.
pub async fn content(text: Value, attached: &[Attached], used: &mut u64) -> Result<Value, String> {
    if attached.is_empty() {
        *used += json_size(&text);
        return Ok(text);
    }
    let (mut blocks, skill) = match text {
        Value::Array(blocks) => (blocks, true),
        text => (vec![json!({"type": "text", "text": text})], false),
    };
    let mut used_now = *used + json_size(&json!(blocks));
    // By their places among what is attached.
    let (mut images, mut unplaced) = (HashMap::new(), Vec::new());
    for (at, file) in attached.iter().enumerate().filter(|(_, file)| file.is_image()) {
        if !file.is_native_image() {
            return Err(format!(
                "Claude does not take images of the type {}, so this message was not sent.",
                file.media_type
            ));
        }
        // What Base64 makes of the image, its block, and the block of the text it parts.
        let size = 4 * file.size.div_ceil(3) + 128;
        if used_now + size > INLINE_BYTES {
            continue;
        }
        used_now += size;
        let source = json!({"type": "base64", "media_type": file.essence(), "data": file.base64().await?});
        images.insert(at, json!({"type": "image", "source": source}));
        unplaced.push(at);
    }
    let mut part = |block: Value, parted: &mut Vec<Value>| {
        let placed = placed(block["text"].as_str().unwrap_or_default(), attached, &unplaced);
        if placed.unplaced.len() == unplaced.len() {
            return parted.push(block);
        }
        parted.extend(placed.pieces.into_iter().filter_map(|piece| match piece {
            Piece::Text(text) => Some(json!({"type": "text", "text": text})),
            Piece::Image(at) => images.remove(&at),
        }));
        unplaced = placed.unplaced;
    };
    let (last, mut parted, mut ends) = (blocks.pop(), Vec::new(), Vec::new());
    blocks.into_iter().for_each(|block| part(block, &mut parted));
    match last {
        Some(last) if skill => ends.push(last),
        Some(last) => part(last, &mut ends),
        None => {}
    }
    // After the images the last block places, as their numbers are.
    let follow = ends.iter().any(|block| block["type"] == "image");
    let rest: Vec<Value> = unplaced.iter().filter_map(|at| images.remove(at)).collect();
    parted.extend(if follow { ends.into_iter().chain(rest) } else { rest.into_iter().chain(ends) });
    *used = used_now;
    Ok(Value::Array(parted))
}

fn json_size(value: &Value) -> u64 {
    serde_json::to_vec(value).map_or(0, |bytes| bytes.len() as u64)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::attachments::tests::{PIXELS, image, pointed};
    use crate::store::tests::TestDirectory;
    use lithium_protocol::Bytes;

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

    #[tokio::test]
    async fn an_image_the_text_places_goes_to_claude_there_and_the_block_a_skill_starts_stays_whole() {
        let directory = TestDirectory::new();
        let image = image(&directory);
        let attached = [image.clone(), image];
        let skill = json!([{"type": "text", "text": "/review [Image 1] closely"}]);

        let placed = content(json!("See [Image 1] closely"), &attached, &mut 0).await.unwrap();
        let whole = content(skill.clone(), &attached, &mut 0).await.unwrap();

        let source = json!({"type": "base64", "media_type": "image/png", "data": Bytes(PIXELS.to_vec()).base64()});
        let image = json!({"type": "image", "source": source});
        let text = |text: &str| json!({"type": "text", "text": text});
        assert_eq!(placed, json!([text("See "), image, text("[Image 1] closely"), image]));
        assert_eq!(whole, json!([image, image, skill[0]]));
    }
}
