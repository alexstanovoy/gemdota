//! Retained Panorama scene. The host supplies assets, data changes and timestamps.
//! Layout, text, paint order and hit geometry live here, independently of rendering.

mod geometry;

pub use geometry::{LayoutUnit, PhysicalPx, Rect, Viewport};
