//! Where a message's text places its images. A marker, as [`lithium_protocol::image_marker`] writes it, names one of
//! the message's images by its number among them, and the text is all that says so. So the text has to follow its
//! images: a marker goes with the image it names, and the markers of the images after one that comes or goes take
//! their new numbers. An app writes and reads its markers by these, and the library keeps a draft's text by them as
//! its files change.

use lithium_protocol::{image_marker, image_markers};
use std::ops::Range;

/// The number a message's text names each of its files by, from their media types in the order attached: an image's
/// place among the images, counted from 1, and none for any other file.
fn numbered<'a>(media_types: impl IntoIterator<Item = &'a str>) -> impl Iterator<Item = Option<usize>> {
    let mut images = 0;
    media_types.into_iter().map(move |media_type| {
        media_type.starts_with("image/").then(|| {
            images += 1;
            images
        })
    })
}

/// How many of a message's files its text numbers.
pub fn images<'a>(media_types: impl IntoIterator<Item = &'a str>) -> usize {
    numbered(media_types).flatten().count()
}

/// Each marker of `text` that names one of its message's `images`, in the order written: where it is, and the number
/// it names. Any other marker is plain words.
pub fn placed(text: &str, images: usize) -> Vec<(Range<usize>, usize)> {
    image_markers(text).into_iter().filter(|(_, number)| (1..=images).contains(number)).collect()
}

/// The number each of a message's files carries where it shows beside `text`, from their media types in the order
/// attached: the one the text names it by, where the text places any of the message's images, and none for any file
/// where it places none, so that a message that places no image shows as one always has.
pub fn numbers<'a>(text: &str, media_types: impl IntoIterator<Item = &'a str>) -> Vec<Option<usize>> {
    let numbers: Vec<Option<usize>> = numbered(media_types).collect();
    let images = numbers.iter().flatten().count();
    match placed(text, images).is_empty() {
        true => vec![None; numbers.len()],
        false => numbers,
    }
}

/// What says which file an attachment is, where it stands as words: its `label`, after the `number` its message's
/// text names it by, where it names it.
pub fn named(number: Option<usize>, label: &str) -> String {
    match number {
        Some(number) => format!("{number} · {label}"),
        None => label.to_owned(),
    }
}

/// `text` once the image numbered `gone` of its message's `images` is taken off it: the markers that placed it go,
/// each with the space that set it apart, and those of the images after it name them by their new numbers.
pub fn without(text: &str, gone: usize, images: usize) -> String {
    renumbered(text, images, |number| match number.cmp(&gone) {
        std::cmp::Ordering::Less => Some(number),
        std::cmp::Ordering::Equal => None,
        std::cmp::Ordering::Greater => Some(number - 1),
    })
}

/// `text` once `put` images are put before its message's `images`: each marker names its image by its new number.
pub fn behind(text: &str, put: usize, images: usize) -> String {
    renumbered(text, images, |number| Some(number + put))
}

/// What to write at the byte `at` of `text` to place there those of its message's images numbered `numbers`: a marker
/// each, a space between two, and a space at either side where words would otherwise touch one. An image the text
/// names already is placed where it names it, so nothing is written for it.
pub fn written(text: &str, at: usize, numbers: impl IntoIterator<Item = usize>) -> String {
    let named: Vec<usize> = image_markers(text).into_iter().map(|(_, number)| number).collect();
    let markers: Vec<String> = numbers.into_iter().filter(|number| !named.contains(number)).map(image_marker).collect();
    if markers.is_empty() {
        return String::new();
    }
    let (before, after) = text.split_at(at);
    let lead = if before.is_empty() || before.ends_with(char::is_whitespace) { "" } else { " " };
    let trail = if after.starts_with(char::is_whitespace) { "" } else { " " };
    format!("{lead}{}{trail}", markers.join(" "))
}

/// `text` with each marker that names one of `images` naming what `to` gives for its number, or gone where that is
/// nothing. One that goes takes the space after it where it stood at the start of a line or after a space, so that
/// taking it off leaves the words as they were before it was written.
fn renumbered(text: &str, images: usize, to: impl Fn(usize) -> Option<usize>) -> String {
    let (mut renumbered, mut from) = (String::with_capacity(text.len()), 0);
    for (marker, number) in placed(text, images) {
        renumbered.push_str(&text[from..marker.start]);
        from = marker.end;
        match to(number) {
            Some(number) => renumbered.push_str(&image_marker(number)),
            None => {
                let apart = text[..marker.start].chars().next_back().is_none_or(char::is_whitespace);
                from += usize::from(apart && text[marker.end..].starts_with(' '));
            }
        }
    }
    renumbered + &text[from..]
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A marker left naming its image by the old number would quietly point at another picture.
    #[test]
    fn markers_follow_their_images_as_those_before_them_come_and_go() {
        // Three images, and a marker that names none of them.
        let text = "Compare [Image 1] with [Image 3] and not [Image 2] here. [Image 9] names none.";

        let taken_off = "Compare [Image 1] with [Image 2] and not here. [Image 9] names none.";
        assert_eq!(without(text, 2, 3), taken_off);

        let put_before = "Compare [Image 3] with [Image 5] and not [Image 4] here. [Image 9] names none.";
        assert_eq!(behind(text, 2, 3), put_before);
    }
}
