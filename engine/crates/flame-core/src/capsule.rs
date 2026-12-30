//! Cápsulas de pixels: protocolo selado, validação e cópia para backing store.
//!
//! Regras do contrato (seção 9.6 da arquitetura):
//! - um `memfd` novo por envio, sem reuso entre origens;
//! - o produtor escreve, desmapeia, sela (`F_SEAL_WRITE|SHRINK|GROW|SEAL`) e
//!   entrega a posse;
//! - o apresentador mapeia read-only, valida o manifesto inteiro e só então
//!   copia para o backing store, dentro da geometria confiada registrada pelo
//!   controlador;
//! - nada de ponteiros/offsets controlados pelo produtor além de coordenadas
//!   inteiras validadas; qualquer dúvida rejeita a cápsula inteira.

use crate::geom::Rect;
use std::collections::{HashMap, HashSet};
use std::fmt;
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::ptr;
use std::slice;

pub const TILE: u32 = 64;
pub const TILE_BYTES: usize = 64 * 64 * 4;
/// 240 tiles ≈ 3,9 MiB, dentro do teto de 4 MiB por cápsula.
pub const MAX_TILES_PER_CAPSULE: usize = 240;
pub const MAX_CAPSULE_BYTES: usize = 4 * 1024 * 1024;
pub const MAX_LAYER_DIM: u32 = 16384;
pub const MAX_BACKING_BYTES: usize = 64 * 1024 * 1024;

pub const CAPSULE_MAGIC: [u8; 4] = *b"FCLP";
pub const CAPSULE_VERSION: u16 = 1;
pub const HEADER_SIZE: usize = 64;
pub const ENTRY_SIZE: usize = 16;

const REQUIRED_SEALS: libc::c_int =
    libc::F_SEAL_WRITE | libc::F_SEAL_SHRINK | libc::F_SEAL_GROW | libc::F_SEAL_SEAL;

#[derive(Debug)]
pub enum CapsuleError {
    Io(io::Error),
    BadMagic,
    BadVersion,
    BadHeader,
    TooLarge,
    Truncated,
    BadTileCount,
    BadGeometry,
    DuplicateTile,
    BadTileDims,
    Overflow,
    Unsealed,
    UnknownLayer,
    LayerMismatch,
    StaleFrame,
    DestinationOutOfBounds,
    BadTileData,
}

impl fmt::Display for CapsuleError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            CapsuleError::Io(e) => write!(f, "erro de E/S: {e}"),
            CapsuleError::BadMagic => write!(f, "magic inválido"),
            CapsuleError::BadVersion => write!(f, "versão inválida"),
            CapsuleError::BadHeader => write!(f, "cabeçalho inválido"),
            CapsuleError::TooLarge => write!(f, "cápsula acima do teto"),
            CapsuleError::Truncated => write!(f, "cápsula truncada"),
            CapsuleError::BadTileCount => write!(f, "contagem de tiles inválida"),
            CapsuleError::BadGeometry => write!(f, "geometria fora do limite"),
            CapsuleError::DuplicateTile => write!(f, "tile duplicado"),
            CapsuleError::BadTileDims => write!(f, "dimensões de tile inválidas"),
            CapsuleError::Overflow => write!(f, "overflow aritmético"),
            CapsuleError::Unsealed => write!(f, "cápsula sem os selos obrigatórios"),
            CapsuleError::UnknownLayer => write!(f, "layer não registrada"),
            CapsuleError::LayerMismatch => write!(f, "tamanho da layer diverge do registro"),
            CapsuleError::StaleFrame => write!(f, "frame fora de ordem (replay)"),
            CapsuleError::DestinationOutOfBounds => write!(f, "destino fora da região de conteúdo"),
            CapsuleError::BadTileData => write!(f, "dados de tile inválidos"),
        }
    }
}

impl std::error::Error for CapsuleError {}

impl From<io::Error> for CapsuleError {
    fn from(e: io::Error) -> Self {
        CapsuleError::Io(e)
    }
}

pub type Result<T> = std::result::Result<T, CapsuleError>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TileEntry {
    pub tx: u16,
    pub ty: u16,
    pub valid_w: u16,
    pub valid_h: u16,
}

#[derive(Debug, Clone)]
pub struct ParsedCapsule {
    pub layer_id: u32,
    pub frame_seq: u64,
    pub layer_w: u32,
    pub layer_h: u32,
    pub tiles: Vec<TileEntry>,
    pub data_offset: usize,
    pub total_size: usize,
}

fn read_u16(b: &[u8], off: usize) -> Result<u16> {
    let s = b.get(off..off + 2).ok_or(CapsuleError::Truncated)?;
    Ok(u16::from_le_bytes([s[0], s[1]]))
}

fn read_u32(b: &[u8], off: usize) -> Result<u32> {
    let s = b.get(off..off + 4).ok_or(CapsuleError::Truncated)?;
    Ok(u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
}

fn read_u64(b: &[u8], off: usize) -> Result<u64> {
    let s = b.get(off..off + 8).ok_or(CapsuleError::Truncated)?;
    Ok(u64::from_le_bytes([
        s[0], s[1], s[2], s[3], s[4], s[5], s[6], s[7],
    ]))
}

fn put_u16(b: &mut [u8], off: usize, v: u16) {
    b[off..off + 2].copy_from_slice(&v.to_le_bytes());
}

fn put_u32(b: &mut [u8], off: usize, v: u32) {
    b[off..off + 4].copy_from_slice(&v.to_le_bytes());
}

fn put_u64(b: &mut [u8], off: usize, v: u64) {
    b[off..off + 8].copy_from_slice(&v.to_le_bytes());
}

fn validate_tile_geometry(
    layer_w: u32,
    layer_h: u32,
    entry: &TileEntry,
) -> Result<()> {
    if layer_w == 0 || layer_h == 0 || layer_w > MAX_LAYER_DIM || layer_h > MAX_LAYER_DIM {
        return Err(CapsuleError::BadGeometry);
    }
    if entry.valid_w == 0
        || entry.valid_h == 0
        || entry.valid_w as u32 > TILE
        || entry.valid_h as u32 > TILE
    {
        return Err(CapsuleError::BadTileDims);
    }
    let px = (entry.tx as u32)
        .checked_mul(TILE)
        .ok_or(CapsuleError::Overflow)?;
    let py = (entry.ty as u32)
        .checked_mul(TILE)
        .ok_or(CapsuleError::Overflow)?;
    if px >= layer_w || py >= layer_h {
        return Err(CapsuleError::BadGeometry);
    }
    let rem_w = layer_w - px;
    let rem_h = layer_h - py;
    if entry.valid_w as u32 > rem_w.min(TILE) || entry.valid_h as u32 > rem_h.min(TILE) {
        return Err(CapsuleError::BadGeometry);
    }
    Ok(())
}

/// Parser puro: valida o manifesto inteiro sem mapear nem confiar no produtor.
pub fn parse_capsule(bytes: &[u8]) -> Result<ParsedCapsule> {
    if bytes.len() > MAX_CAPSULE_BYTES {
        return Err(CapsuleError::TooLarge);
    }
    if bytes.len() < HEADER_SIZE {
        return Err(CapsuleError::Truncated);
    }
    if bytes[0..4] != CAPSULE_MAGIC {
        return Err(CapsuleError::BadMagic);
    }
    let version = read_u16(bytes, 4)?;
    if version != CAPSULE_VERSION {
        return Err(CapsuleError::BadVersion);
    }
    let flags = read_u16(bytes, 6)?;
    if flags != 0 {
        return Err(CapsuleError::BadHeader);
    }
    let tile_count = read_u32(bytes, 8)? as usize;
    if tile_count == 0 || tile_count > MAX_TILES_PER_CAPSULE {
        return Err(CapsuleError::BadTileCount);
    }
    let layer_id = read_u32(bytes, 12)?;
    let frame_seq = read_u64(bytes, 16)?;
    let layer_w = read_u32(bytes, 24)?;
    let layer_h = read_u32(bytes, 28)?;
    if layer_w == 0 || layer_h == 0 || layer_w > MAX_LAYER_DIM || layer_h > MAX_LAYER_DIM {
        return Err(CapsuleError::BadGeometry);
    }
    if bytes[48..64].iter().any(|&b| b != 0) {
        return Err(CapsuleError::BadHeader);
    }
    let entries_bytes = tile_count
        .checked_mul(ENTRY_SIZE)
        .ok_or(CapsuleError::Overflow)?;
    let data_offset_u64 = HEADER_SIZE as u64 + entries_bytes as u64;
    let data_offset = usize::try_from(data_offset_u64).map_err(|_| CapsuleError::Overflow)?;
    let data_bytes = tile_count
        .checked_mul(TILE_BYTES)
        .ok_or(CapsuleError::Overflow)?;
    let total_size = data_offset
        .checked_add(data_bytes)
        .ok_or(CapsuleError::Overflow)?;
    let total_size_u64 = total_size as u64;
    let declared_offset = read_u64(bytes, 32)?;
    let declared_total = read_u64(bytes, 40)?;
    if declared_offset != data_offset_u64 || declared_total != total_size_u64 {
        return Err(CapsuleError::BadHeader);
    }
    if total_size > MAX_CAPSULE_BYTES {
        return Err(CapsuleError::TooLarge);
    }
    if bytes.len() != total_size {
        return Err(CapsuleError::Truncated);
    }
    let mut tiles = Vec::with_capacity(tile_count);
    let mut seen = HashSet::with_capacity(tile_count);
    for i in 0..tile_count {
        let off = HEADER_SIZE + i * ENTRY_SIZE;
        let tx = read_u16(bytes, off)?;
        let ty = read_u16(bytes, off + 2)?;
        let valid_w = read_u16(bytes, off + 4)?;
        let valid_h = read_u16(bytes, off + 6)?;
        let reserved = read_u64(bytes, off + 8)?;
        if reserved != 0 {
            return Err(CapsuleError::BadHeader);
        }
        let entry = TileEntry {
            tx,
            ty,
            valid_w,
            valid_h,
        };
        validate_tile_geometry(layer_w, layer_h, &entry)?;
        if !seen.insert((tx, ty)) {
            return Err(CapsuleError::DuplicateTile);
        }
        tiles.push(entry);
    }
    Ok(ParsedCapsule {
        layer_id,
        frame_seq,
        layer_w,
        layer_h,
        tiles,
        data_offset,
        total_size,
    })
}

struct Mapping {
    ptr: *mut libc::c_void,
    len: usize,
}

impl Mapping {
    fn map_read_only(fd: RawFd, len: usize) -> Result<Self> {
        if len == 0 {
            return Err(CapsuleError::Truncated);
        }
        let p = unsafe {
            libc::mmap(
                ptr::null_mut(),
                len,
                libc::PROT_READ,
                libc::MAP_PRIVATE,
                fd,
                0,
            )
        };
        if p == libc::MAP_FAILED {
            return Err(CapsuleError::Io(io::Error::last_os_error()));
        }
        Ok(Self { ptr: p, len })
    }

    fn map_read_write(fd: RawFd, len: usize) -> Result<Self> {
        if len == 0 {
            return Err(CapsuleError::Truncated);
        }
        let p = unsafe {
            libc::mmap(
                ptr::null_mut(),
                len,
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_SHARED,
                fd,
                0,
            )
        };
        if p == libc::MAP_FAILED {
            return Err(CapsuleError::Io(io::Error::last_os_error()));
        }
        Ok(Self { ptr: p, len })
    }

    fn as_slice(&self) -> &[u8] {
        unsafe { slice::from_raw_parts(self.ptr as *const u8, self.len) }
    }

    fn as_mut_slice(&mut self) -> &mut [u8] {
        unsafe { slice::from_raw_parts_mut(self.ptr as *mut u8, self.len) }
    }
}

impl Drop for Mapping {
    fn drop(&mut self) {
        unsafe {
            libc::munmap(self.ptr, self.len);
        }
    }
}

fn create_memfd(len: usize) -> Result<OwnedFd> {
    let name = b"flame-capsule\0";
    let flags = libc::MFD_CLOEXEC | libc::MFD_ALLOW_SEALING;
    let fd = unsafe { libc::memfd_create(name.as_ptr() as *const libc::c_char, flags) };
    if fd < 0 {
        return Err(CapsuleError::Io(io::Error::last_os_error()));
    }
    let owned = unsafe { OwnedFd::from_raw_fd(fd) };
    let rc = unsafe { libc::ftruncate(owned.as_raw_fd(), len as libc::off_t) };
    if rc != 0 {
        return Err(CapsuleError::Io(io::Error::last_os_error()));
    }
    Ok(owned)
}

fn apply_seals(fd: RawFd) -> Result<()> {
    let rc = unsafe { libc::fcntl(fd, libc::F_ADD_SEALS, REQUIRED_SEALS) };
    if rc < 0 {
        return Err(CapsuleError::Unsealed);
    }
    Ok(())
}

#[derive(Debug, Clone, Copy)]
pub struct TileRef<'a> {
    pub tx: u16,
    pub ty: u16,
    pub valid_w: u16,
    pub valid_h: u16,
    pub pixels: &'a [u8],
}

/// Cápsula selada e com posse única. O `Drop` fecha o fd.
pub struct SealedCapsule {
    fd: OwnedFd,
    len: usize,
}

impl SealedCapsule {
    pub fn byte_len(&self) -> usize {
        self.len
    }

    /// Monta a cápsula em um `memfd` novo, escreve o manifesto e os tiles,
    /// desmapeia e sela. Qualquer erro antes da selagem descarta o fd.
    pub fn build(
        layer_id: u32,
        frame_seq: u64,
        layer_w: u32,
        layer_h: u32,
        tiles: &[TileRef<'_>],
    ) -> Result<Self> {
        if tiles.is_empty() || tiles.len() > MAX_TILES_PER_CAPSULE {
            return Err(CapsuleError::BadTileCount);
        }
        if layer_w == 0 || layer_h == 0 || layer_w > MAX_LAYER_DIM || layer_h > MAX_LAYER_DIM {
            return Err(CapsuleError::BadGeometry);
        }
        let mut seen = HashSet::with_capacity(tiles.len());
        let mut entries = Vec::with_capacity(tiles.len());
        for t in tiles {
            if t.pixels.len() != TILE_BYTES {
                return Err(CapsuleError::BadTileData);
            }
            let entry = TileEntry {
                tx: t.tx,
                ty: t.ty,
                valid_w: t.valid_w,
                valid_h: t.valid_h,
            };
            validate_tile_geometry(layer_w, layer_h, &entry)?;
            if !seen.insert((t.tx, t.ty)) {
                return Err(CapsuleError::DuplicateTile);
            }
            entries.push(entry);
        }
        let entries_bytes = tiles
            .len()
            .checked_mul(ENTRY_SIZE)
            .ok_or(CapsuleError::Overflow)?;
        let data_offset = HEADER_SIZE
            .checked_add(entries_bytes)
            .ok_or(CapsuleError::Overflow)?;
        let data_bytes = tiles
            .len()
            .checked_mul(TILE_BYTES)
            .ok_or(CapsuleError::Overflow)?;
        let total_size = data_offset
            .checked_add(data_bytes)
            .ok_or(CapsuleError::Overflow)?;
        if total_size > MAX_CAPSULE_BYTES {
            return Err(CapsuleError::TooLarge);
        }

        let fd = create_memfd(total_size)?;
        {
            let mut map = Mapping::map_read_write(fd.as_raw_fd(), total_size)?;
            let buf = map.as_mut_slice();
            buf[0..4].copy_from_slice(&CAPSULE_MAGIC);
            put_u16(buf, 4, CAPSULE_VERSION);
            put_u16(buf, 6, 0);
            put_u32(buf, 8, tiles.len() as u32);
            put_u32(buf, 12, layer_id);
            put_u64(buf, 16, frame_seq);
            put_u32(buf, 24, layer_w);
            put_u32(buf, 28, layer_h);
            put_u64(buf, 32, data_offset as u64);
            put_u64(buf, 40, total_size as u64);
            for (i, e) in entries.iter().enumerate() {
                let off = HEADER_SIZE + i * ENTRY_SIZE;
                put_u16(buf, off, e.tx);
                put_u16(buf, off + 2, e.ty);
                put_u16(buf, off + 4, e.valid_w);
                put_u16(buf, off + 6, e.valid_h);
                put_u64(buf, off + 8, 0);
            }
            for (i, t) in tiles.iter().enumerate() {
                let off = data_offset + i * TILE_BYTES;
                buf[off..off + TILE_BYTES].copy_from_slice(t.pixels);
            }
            // `map` é desmapeado aqui, antes de selar: sem alias gravável.
        }
        apply_seals(fd.as_raw_fd())?;
        Ok(Self { fd, len: total_size })
    }

    /// Como `build`, mas o produtor rasteriza cada tile direto no `memfd`,
    /// sem buffer intermediário. `draw` recebe o índice e os pixels BGRA.
    pub fn render(
        layer_id: u32,
        frame_seq: u64,
        layer_w: u32,
        layer_h: u32,
        tiles: &[(u16, u16)],
        mut draw: impl FnMut(usize, &mut [u32]),
    ) -> Result<Self> {
        if tiles.is_empty() || tiles.len() > MAX_TILES_PER_CAPSULE {
            return Err(CapsuleError::BadTileCount);
        }
        let mut seen = HashSet::with_capacity(tiles.len());
        let mut entries = Vec::with_capacity(tiles.len());
        for &(tx, ty) in tiles {
            let e = TileEntry { tx, ty, valid_w: TILE as u16, valid_h: TILE as u16 };
            validate_tile_geometry(layer_w, layer_h, &e)?;
            if !seen.insert((tx, ty)) {
                return Err(CapsuleError::DuplicateTile);
            }
            entries.push(e);
        }
        // Dados alinhados: cabeçalho (64) + entradas (16 cada) é múltiplo de 16.
        let data_offset = HEADER_SIZE + tiles.len() * ENTRY_SIZE;
        let total_size = data_offset + tiles.len() * TILE_BYTES;
        if total_size > MAX_CAPSULE_BYTES {
            return Err(CapsuleError::TooLarge);
        }
        let fd = create_memfd(total_size)?;
        {
            let mut map = Mapping::map_read_write(fd.as_raw_fd(), total_size)?;
            let buf = map.as_mut_slice();
            buf[0..4].copy_from_slice(&CAPSULE_MAGIC);
            put_u16(buf, 4, CAPSULE_VERSION);
            put_u32(buf, 8, tiles.len() as u32);
            put_u32(buf, 12, layer_id);
            put_u64(buf, 16, frame_seq);
            put_u32(buf, 24, layer_w);
            put_u32(buf, 28, layer_h);
            put_u64(buf, 32, data_offset as u64);
            put_u64(buf, 40, total_size as u64);
            for (i, e) in entries.iter().enumerate() {
                let off = HEADER_SIZE + i * ENTRY_SIZE;
                put_u16(buf, off, e.tx);
                put_u16(buf, off + 2, e.ty);
                put_u16(buf, off + 4, e.valid_w);
                put_u16(buf, off + 6, e.valid_h);
            }
            for i in 0..tiles.len() {
                let off = data_offset + i * TILE_BYTES;
                let t = &mut buf[off..off + TILE_BYTES];
                // SAFETY: mmap é alinhado à página e `off` é múltiplo de 16.
                let px = unsafe { slice::from_raw_parts_mut(t.as_mut_ptr() as *mut u32, TILE_BYTES / 4) };
                draw(i, px);
            }
        }
        apply_seals(fd.as_raw_fd())?;
        Ok(Self { fd, len: total_size })
    }

    pub fn as_raw_fd(&self) -> RawFd {
        self.fd.as_raw_fd()
    }

    pub fn into_owned_fd(self) -> OwnedFd {
        self.fd
    }
}

/// Cápsula aberta read-only e já validada pelo parser.
pub struct CapsuleView {
    _fd: OwnedFd,
    mapping: Mapping,
    parsed: ParsedCapsule,
}

impl fmt::Debug for CapsuleView {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CapsuleView")
            .field("parsed", &self.parsed)
            .finish_non_exhaustive()
    }
}

impl CapsuleView {
    /// Abre a cápsula conferindo os selos obrigatórios antes de mapear.
    pub fn open(fd: OwnedFd) -> Result<Self> {
        let seals = unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_GET_SEALS) };
        if seals < 0 {
            return Err(CapsuleError::Io(io::Error::last_os_error()));
        }
        if seals & REQUIRED_SEALS != REQUIRED_SEALS {
            return Err(CapsuleError::Unsealed);
        }
        let mut stat: libc::stat = unsafe { std::mem::zeroed() };
        if unsafe { libc::fstat(fd.as_raw_fd(), &mut stat) } != 0 {
            return Err(CapsuleError::Io(io::Error::last_os_error()));
        }
        if stat.st_size < 0 {
            return Err(CapsuleError::Truncated);
        }
        let len = usize::try_from(stat.st_size).map_err(|_| CapsuleError::TooLarge)?;
        if len > MAX_CAPSULE_BYTES {
            return Err(CapsuleError::TooLarge);
        }
        let mapping = Mapping::map_read_only(fd.as_raw_fd(), len)?;
        let parsed = parse_capsule(mapping.as_slice())?;
        Ok(Self {
            _fd: fd,
            mapping,
            parsed,
        })
    }

    pub fn parsed(&self) -> &ParsedCapsule {
        &self.parsed
    }

    pub fn tile_pixels(&self, index: usize) -> Result<&[u8]> {
        if index >= self.parsed.tiles.len() {
            return Err(CapsuleError::BadTileData);
        }
        let off = self
            .parsed
            .data_offset
            .checked_add(index.checked_mul(TILE_BYTES).ok_or(CapsuleError::Overflow)?)
            .ok_or(CapsuleError::Overflow)?;
        let bytes = self.mapping.as_slice();
        bytes
            .get(off..off + TILE_BYTES)
            .ok_or(CapsuleError::Truncated)
    }

    pub fn bytes(&self) -> &[u8] {
        self.mapping.as_slice()
    }
}

/// Geometria confiável de uma layer, registrada pelo controlador.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LayerRegistration {
    pub layer_id: u32,
    pub origin_x: u32,
    pub origin_y: u32,
    pub width: u32,
    pub height: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ComposeStats {
    pub tiles: usize,
    pub pixels: u64,
    pub bytes: u64,
}

struct CopyPlan {
    tile_index: usize,
    dest_x: u32,
    dest_y: u32,
    w: u32,
    h: u32,
}

/// Apresentador mínimo da fatia S2: backing store + validação de layers.
/// Não representa ainda z-order/transformações; isso entra no compositor.
pub struct Presenter {
    viewport_w: u32,
    viewport_h: u32,
    content: Rect,
    layers: HashMap<u32, LayerRegistration>,
    last_seq: HashMap<u32, u64>,
    backing: Vec<u8>,
}

impl Presenter {
    pub fn new(
        viewport_w: u32,
        viewport_h: u32,
        content: Rect,
        layers: Vec<LayerRegistration>,
    ) -> Result<Self> {
        if viewport_w == 0 || viewport_h == 0 {
            return Err(CapsuleError::BadGeometry);
        }
        let viewport = Rect::new(0, 0, viewport_w, viewport_h);
        if !content.contained_in(&viewport) || content.is_empty() {
            return Err(CapsuleError::BadGeometry);
        }
        let mut map = HashMap::with_capacity(layers.len());
        for layer in layers {
            if layer.width == 0
                || layer.height == 0
                || layer.width > MAX_LAYER_DIM
                || layer.height > MAX_LAYER_DIM
            {
                return Err(CapsuleError::BadGeometry);
            }
            let r = Rect::new(layer.origin_x, layer.origin_y, layer.width, layer.height);
            if !r.contained_in(&content) {
                return Err(CapsuleError::DestinationOutOfBounds);
            }
            if map.insert(layer.layer_id, layer).is_some() {
                return Err(CapsuleError::BadGeometry);
            }
        }
        let pixels = (viewport_w as usize)
            .checked_mul(viewport_h as usize)
            .and_then(|n| n.checked_mul(4))
            .ok_or(CapsuleError::Overflow)?;
        if pixels > MAX_BACKING_BYTES {
            return Err(CapsuleError::TooLarge);
        }
        // 0xA5 é só um padrão de teste para detectar áreas não pintadas/chrome.
        let backing = vec![0xA5u8; pixels];
        Ok(Self {
            viewport_w,
            viewport_h,
            content,
            layers: map,
            last_seq: HashMap::new(),
            backing,
        })
    }

    pub fn backing(&self) -> &[u8] {
        &self.backing
    }

    pub fn content_rect(&self) -> Rect {
        self.content
    }

    pub fn viewport(&self) -> (u32, u32) {
        (self.viewport_w, self.viewport_h)
    }

    pub fn submit(&mut self, view: &CapsuleView) -> Result<ComposeStats> {
        let parsed = view.parsed();
        let layer = self
            .layers
            .get(&parsed.layer_id)
            .copied()
            .ok_or(CapsuleError::UnknownLayer)?;
        if parsed.layer_w != layer.width || parsed.layer_h != layer.height {
            return Err(CapsuleError::LayerMismatch);
        }
        let last = self.last_seq.get(&parsed.layer_id).copied().unwrap_or(0);
        if parsed.frame_seq <= last {
            return Err(CapsuleError::StaleFrame);
        }

        let mut plans = Vec::with_capacity(parsed.tiles.len());
        let mut pixels: u64 = 0;
        let mut bytes: u64 = 0;
        for (i, t) in parsed.tiles.iter().enumerate() {
            let lx = (t.tx as u32)
                .checked_mul(TILE)
                .ok_or(CapsuleError::Overflow)?;
            let ly = (t.ty as u32)
                .checked_mul(TILE)
                .ok_or(CapsuleError::Overflow)?;
            let abs_x = layer
                .origin_x
                .checked_add(lx)
                .ok_or(CapsuleError::Overflow)?;
            let abs_y = layer
                .origin_y
                .checked_add(ly)
                .ok_or(CapsuleError::Overflow)?;
            let dest_rect = Rect::new(abs_x, abs_y, t.valid_w as u32, t.valid_h as u32);
            if !dest_rect.contained_in(&self.content) {
                return Err(CapsuleError::DestinationOutOfBounds);
            }
            let w = t.valid_w as u32;
            let h = t.valid_h as u32;
            let dest_end_x = abs_x as u64 + w as u64;
            let dest_end_y = abs_y as u64 + h as u64;
            if dest_end_x > self.viewport_w as u64 || dest_end_y > self.viewport_h as u64 {
                return Err(CapsuleError::DestinationOutOfBounds);
            }
            pixels = pixels
                .checked_add(w as u64 * h as u64)
                .ok_or(CapsuleError::Overflow)?;
            bytes = bytes
                .checked_add(w as u64 * h as u64 * 4)
                .ok_or(CapsuleError::Overflow)?;
            plans.push(CopyPlan {
                tile_index: i,
                dest_x: abs_x,
                dest_y: abs_y,
                w,
                h,
            });
        }

        for plan in &plans {
            let src = view.tile_pixels(plan.tile_index)?;
            for row in 0..plan.h as usize {
                let src_row = row * (TILE as usize) * 4;
                let src_len = plan.w as usize * 4;
                let dst_row = (plan.dest_y as usize + row) * (self.viewport_w as usize) * 4;
                let dst_start = dst_row + plan.dest_x as usize * 4;
                let dst_end = dst_start
                    .checked_add(src_len)
                    .ok_or(CapsuleError::Overflow)?;
                let dst = self
                    .backing
                    .get_mut(dst_start..dst_end)
                    .ok_or(CapsuleError::DestinationOutOfBounds)?;
                dst.copy_from_slice(
                    src.get(src_row..src_row + src_len)
                        .ok_or(CapsuleError::Truncated)?,
                );
            }
        }
        self.last_seq.insert(parsed.layer_id, parsed.frame_seq);
        Ok(ComposeStats {
            tiles: plans.len(),
            pixels,
            bytes,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pattern(seed: u8) -> Vec<u8> {
        let mut v = vec![0u8; TILE_BYTES];
        for (i, b) in v.iter_mut().enumerate() {
            *b = seed.wrapping_add((i % 251) as u8);
        }
        v
    }

    fn build_valid(seq: u64) -> SealedCapsule {
        let p1 = pattern(1);
        let p2 = pattern(2);
        let tiles = [
            TileRef {
                tx: 0,
                ty: 0,
                valid_w: 64,
                valid_h: 64,
                pixels: &p1,
            },
            TileRef {
                tx: 1,
                ty: 0,
                valid_w: 40,
                valid_h: 20,
                pixels: &p2,
            },
        ];
        SealedCapsule::build(7, seq, 128, 64, &tiles).unwrap()
    }

    fn presenter() -> Presenter {
        Presenter::new(
            200,
            160,
            Rect::new(0, 40, 200, 100),
            vec![LayerRegistration {
                layer_id: 7,
                origin_x: 10,
                origin_y: 50,
                width: 128,
                height: 64,
            }],
        )
        .unwrap()
    }

    #[test]
    fn valid_capsule_composes_inside_content_only() {
        let cap = build_valid(1);
        let view = CapsuleView::open(cap.into_owned_fd()).unwrap();
        let mut p = presenter();
        let stats = p.submit(&view).unwrap();
        assert_eq!(stats.tiles, 2);
        assert_eq!(stats.pixels, 64 * 64 + 40 * 20);
        let backing = p.backing();
        let w = 200usize;
        // pixel (0,0) do tile 0 cai em (10,50)
        let off = ((50 * w + 10) * 4) as usize;
        assert_eq!(&backing[off..off + 4], &pattern(1)[0..4]);
        // (10+64, 50) = tile 1, pixel (0,0) do padrão 2
        let off2 = ((50 * w + 74) * 4) as usize;
        assert_eq!(&backing[off2..off2 + 4], &pattern(2)[0..4]);
        // chrome (0..40) e área fora do tile continuam 0xA5
        assert!(backing[..40 * w * 4].iter().all(|&b| b == 0xA5));
        let off3 = ((50 * w + 9) * 4) as usize;
        assert_eq!(backing[off3], 0xA5);
    }

    #[test]
    fn rejects_unsealed_fd() {
        let fd = create_memfd(HEADER_SIZE + ENTRY_SIZE + TILE_BYTES).unwrap();
        let raw = fd.as_raw_fd();
        // preenche um manifesto válido mínimo sem selar
        {
            let mut map = Mapping::map_read_write(raw, HEADER_SIZE + ENTRY_SIZE + TILE_BYTES)
                .unwrap();
            let buf = map.as_mut_slice();
            buf[0..4].copy_from_slice(&CAPSULE_MAGIC);
            put_u16(buf, 4, CAPSULE_VERSION);
            put_u32(buf, 8, 1);
            put_u32(buf, 12, 7);
            put_u64(buf, 16, 1);
            put_u32(buf, 24, 64);
            put_u32(buf, 28, 64);
            put_u64(buf, 32, (HEADER_SIZE + ENTRY_SIZE) as u64);
            put_u64(buf, 40, (HEADER_SIZE + ENTRY_SIZE + TILE_BYTES) as u64);
            put_u16(buf, HEADER_SIZE, 0);
            put_u16(buf, HEADER_SIZE + 2, 0);
            put_u16(buf, HEADER_SIZE + 4, 64);
            put_u16(buf, HEADER_SIZE + 6, 64);
        }
        let err = CapsuleView::open(fd).unwrap_err();
        assert!(matches!(err, CapsuleError::Unsealed));
    }

    #[test]
    fn sealed_fd_rejects_writes() {
        let cap = build_valid(1);
        let fd = cap.as_raw_fd();
        let rc = unsafe { libc::pwrite(fd, b"x".as_ptr() as *const libc::c_void, 1, 0) };
        assert_eq!(rc, -1);
        let err = io::Error::last_os_error();
        assert!(matches!(err.raw_os_error(), Some(libc::EPERM) | Some(libc::EBADF)));
    }

    #[test]
    fn rejects_bad_magic_version_and_truncated() {
        let cap = build_valid(1);
        let view = CapsuleView::open(cap.into_owned_fd()).unwrap();
        let mut bytes = view.bytes().to_vec();
        bytes[0] = b'X';
        assert!(matches!(parse_capsule(&bytes), Err(CapsuleError::BadMagic)));
        let mut bytes = view.bytes().to_vec();
        bytes[4] = 2;
        assert!(matches!(parse_capsule(&bytes), Err(CapsuleError::BadVersion)));
        let bytes = view.bytes();
        assert!(matches!(
            parse_capsule(&bytes[..bytes.len() - 1]),
            Err(CapsuleError::Truncated)
        ));
    }

    #[test]
    fn rejects_out_of_bounds_and_duplicate_tiles() {
        let cap = build_valid(1);
        let view = CapsuleView::open(cap.into_owned_fd()).unwrap();
        let mut bytes = view.bytes().to_vec();
        // tile 0: tx=1 colide com tile 1
        put_u16(&mut bytes, HEADER_SIZE, 1);
        put_u16(&mut bytes, HEADER_SIZE + 2, 0);
        assert!(matches!(
            parse_capsule(&bytes),
            Err(CapsuleError::DuplicateTile)
        ));
        let mut bytes = view.bytes().to_vec();
        // tile 0 aponta para além da largura da layer (128px = 2 tiles)
        put_u16(&mut bytes, HEADER_SIZE, 2);
        assert!(matches!(
            parse_capsule(&bytes),
            Err(CapsuleError::BadGeometry)
        ));
        let mut bytes = view.bytes().to_vec();
        // dimensão de tile maior que o restante da layer
        put_u16(&mut bytes, HEADER_SIZE + 4, 64);
        put_u16(&mut bytes, HEADER_SIZE + 6, 64);
        put_u16(&mut bytes, HEADER_SIZE, 0);
        put_u16(&mut bytes, HEADER_SIZE + 2, 0);
        // tile 1 (tx=1) com valid_w 64 excede 64px restantes? 128-64=64 ok;
        // então testamos tx=1 com valid_w 65 (inválido por >TILE)
        let mut bytes2 = bytes.clone();
        put_u16(&mut bytes2, HEADER_SIZE + ENTRY_SIZE + 4, 65);
        assert!(matches!(
            parse_capsule(&bytes2),
            Err(CapsuleError::BadTileDims) | Err(CapsuleError::BadGeometry)
        ));
    }

    #[test]
    fn rejects_presenter_violations() {
        let mut p = presenter();
        // layer não registrada
        let cap = build_valid(1);
        let v = CapsuleView::open(cap.into_owned_fd()).unwrap();
        // seq 1 ok
        p.submit(&v).unwrap();
        // replay da mesma seq
        let cap = build_valid(1);
        let v = CapsuleView::open(cap.into_owned_fd()).unwrap();
        assert!(matches!(p.submit(&v), Err(CapsuleError::StaleFrame)));
        // frame 2 sobrevive
        let cap = build_valid(2);
        let v = CapsuleView::open(cap.into_owned_fd()).unwrap();
        assert!(p.submit(&v).is_ok());

        // layer registrada fora do content rect é rejeitada na construção
        let bad = Presenter::new(
            200,
            160,
            Rect::new(0, 40, 200, 100),
            vec![LayerRegistration {
                layer_id: 1,
                origin_x: 0,
                origin_y: 0,
                width: 100,
                height: 40,
            }],
        );
        assert!(matches!(bad, Err(CapsuleError::DestinationOutOfBounds)));
    }

    #[test]
    fn presenter_rejects_unknown_layer_and_wrong_size() {
        let mut p = presenter();
        let p1 = pattern(3);
        let tiles = [TileRef {
            tx: 0,
            ty: 0,
            valid_w: 64,
            valid_h: 64,
            pixels: &p1,
        }];
        let cap = SealedCapsule::build(99, 1, 64, 64, &tiles).unwrap();
        let v = CapsuleView::open(cap.into_owned_fd()).unwrap();
        assert!(matches!(p.submit(&v), Err(CapsuleError::UnknownLayer)));

        let cap = SealedCapsule::build(7, 1, 64, 64, &tiles).unwrap();
        let v = CapsuleView::open(cap.into_owned_fd()).unwrap();
        assert!(matches!(p.submit(&v), Err(CapsuleError::LayerMismatch)));
    }

    #[test]
    fn render_writes_tiles_directly_and_validates() {
        let p1 = pattern(1);
        let p2 = pattern(2);
        let fill = |px: &mut [u32], p: &[u8]| {
            for (chunk, dst) in p.chunks_exact(4).zip(px.iter_mut()) {
                *dst = u32::from_le_bytes(chunk.try_into().unwrap());
            }
        };
        let tiles = [(0u16, 0u16), (1, 0)];
        let cap = SealedCapsule::render(7, 3, 128, 64, &tiles, |i, px| {
            fill(px, if i == 0 { &p1 } else { &p2 });
        })
        .unwrap();
        let view = CapsuleView::open(cap.into_owned_fd()).unwrap();
        let refs = [
            TileRef { tx: 0, ty: 0, valid_w: 64, valid_h: 64, pixels: &p1 },
            TileRef { tx: 1, ty: 0, valid_w: 64, valid_h: 64, pixels: &p2 },
        ];
        let built = SealedCapsule::build(7, 3, 128, 64, &refs).unwrap();
        let expected = CapsuleView::open(built.into_owned_fd()).unwrap();
        assert_eq!(view.bytes(), expected.bytes());
        assert_eq!(view.parsed().tiles.len(), 2);

        assert!(matches!(SealedCapsule::render(7, 1, 64, 64, &[], |_, _| {}), Err(CapsuleError::BadTileCount)));
        assert!(matches!(
            SealedCapsule::render(7, 1, 128, 64, &[(0, 0), (0, 0)], |_, _| {}),
            Err(CapsuleError::DuplicateTile)
        ));
        assert!(matches!(
            SealedCapsule::render(7, 1, 128, 64, &[(2, 0)], |_, _| {}),
            Err(CapsuleError::BadGeometry)
        ));
        assert!(matches!(
            SealedCapsule::render(7, 1, 100, 64, &[(1, 0)], |_, _| {}),
            Err(CapsuleError::BadGeometry)
        ));
    }

    #[test]
    fn fuzz_manifest_parser_never_panics() {
        // PRNG determinístico (xorshift64*) — sem dependências externas.
        let mut s: u64 = 0x9E3779B97F4A7C15;
        let mut next = || {
            s ^= s >> 12;
            s ^= s << 25;
            s ^= s >> 27;
            s.wrapping_mul(0x2545F4914F6CDD1D)
        };
        for _ in 0..20_000 {
            let len = (next() as usize) % 300;
            let mut buf = vec![0u8; len];
            for b in &mut buf {
                *b = next() as u8;
            }
            let _ = parse_capsule(&buf);
        }
        // e um cabeçalho válido com entradas corrompidas aleatórias
        let cap = build_valid(1);
        let view = CapsuleView::open(cap.into_owned_fd()).unwrap();
        let base = view.bytes().to_vec();
        for _ in 0..5_000 {
            let mut b = base.clone();
            let flips = (next() as usize) % 8;
            for _ in 0..flips {
                let i = (next() as usize) % b.len();
                b[i] = next() as u8;
            }
            let _ = parse_capsule(&b);
        }
    }
}
