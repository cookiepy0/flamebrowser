//! CSS. Blocos de declaração ficam como fatias do texto-fonte e só são
//! divididos quando uma regra casa pela primeira vez; valores são
//! interpretados ao computar o estilo, e estilos iguais são compartilhados.
pub mod cascade;
pub mod color;
pub mod props;
pub mod select;
pub mod sheet;
pub mod style;
pub mod value;
