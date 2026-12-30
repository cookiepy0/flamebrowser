//! Flame Engine: motor de conteúdo próprio.
//!
//! ```text
//! bytes → HTML (tokenizador incremental) → DOM (arena, handles u32)
//!       → CSS (blocos preguiçosos, estilos compartilhados)
//!       → layout dirigido pelo DOM → fragmentos imutáveis em cache
//!       → display list → hash por tile → raster só do que mudou
//!       → cápsula selada (memfd) → apresentador
//! ```
pub mod atom;
pub mod content;
pub mod css;
pub mod dom;
pub mod font;
pub mod html;
pub mod ipc;
pub mod js;
pub mod layout;
pub mod net;
pub mod page;
pub mod paint;
pub mod url;

/// Identificação padrão, igual à do modo WebKit do navegador.
pub const UA: &str = "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/18.4 Safari/605.1.15";
