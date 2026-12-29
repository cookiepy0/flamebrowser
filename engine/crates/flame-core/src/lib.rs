//! Flame Engine — núcleo de tipos e contratos de baixo nível.
//!
//! Nesta primeira fatia (gate S2) o crate contém:
//! - geometria inteira e limitada para validação de cápsulas;
//! - o protocolo de cápsula selada de uso único (`memfd` + selos);
//! - o apresentador mínimo que valida IDs/geometria registrados e copia tiles
//!   para um backing store, sem tocar na região confiável de chrome.
//!
//! O parser de HTML/CSS/DOM e o rasterizador entram nas próximas fatias.

pub mod capsule;
pub mod geom;

pub use capsule::*;
pub use geom::*;
