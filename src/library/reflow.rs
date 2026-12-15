//! Serving reflowable items (EPUB) from the same pool of open sources as
//! pages: the book's structure, sections as blocks, and the images they use.

use super::ItemSource;
use super::pages::{HEAD_BYTES, SourceError, SourcePool, dimensions};
use crate::formats::reflow::{Block, BlockKind, Book};
use crate::formats::{Content, Registry};

/// Reading order and table of contents. Blocking.
pub fn book(
    pool: &SourcePool,
    registry: &Registry,
    item: &ItemSource,
) -> Result<Book, SourceError> {
    let shared = pool.get(registry, item)?;
    let guard = shared.lock().unwrap();
    match &*guard {
        Content::Reflowable(src) => Ok(src.book().clone()),
        Content::Paged(_) => Err(SourceError::WrongMode),
    }
}

/// A section's blocks, with image sizes read from the image headers. Images
/// missing from the book are left out. Blocking.
pub fn section(
    pool: &SourcePool,
    registry: &Registry,
    item: &ItemSource,
    index: usize,
) -> Result<Vec<Block>, SourceError> {
    let shared = pool.get(registry, item)?;
    let mut guard = shared.lock().unwrap();
    let Content::Reflowable(src) = &mut *guard else {
        return Err(SourceError::WrongMode);
    };
    let mut blocks = src.section(index)?;
    blocks.retain_mut(|block| {
        let BlockKind::Image {
            path,
            width,
            height,
            ..
        } = &mut block.kind
        else {
            return true;
        };
        let Ok(head) = src.resource_head(path, HEAD_BYTES) else {
            tracing::debug!("{}: image {path} is not in the book", item.path.display());
            return false;
        };
        let dims = dimensions(&head)
            .or_else(|| src.resource(path).ok().and_then(|full| dimensions(&full)));
        if let Some((w, h)) = dims {
            (*width, *height) = (Some(w), Some(h));
        }
        true
    });
    Ok(blocks)
}

/// A file inside the book, by archive path. Blocking.
pub fn resource(
    pool: &SourcePool,
    registry: &Registry,
    item: &ItemSource,
    path: &str,
) -> Result<Vec<u8>, SourceError> {
    let shared = pool.get(registry, item)?;
    let mut guard = shared.lock().unwrap();
    let Content::Reflowable(src) = &mut *guard else {
        return Err(SourceError::WrongMode);
    };
    Ok(src.resource(path)?)
}
