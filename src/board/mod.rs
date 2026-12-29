//! The whiteboard: items, drawing, text, charts and templates (a port of
//! InkForge's engine), where its boards are kept, and what it needs from
//! Windows (file boxes, a pen's pressure, the clipboard). Its window is
//! src/ui/board.

pub mod chart;
pub mod clip;
pub mod doc;
pub mod files;
pub mod geom;
pub mod links;
pub mod model;
pub mod pen;
pub mod recognize;
pub mod render;
pub mod store;
pub mod templates;
pub mod text;
