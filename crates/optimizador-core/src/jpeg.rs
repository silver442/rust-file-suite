//! Transcodificación de JPEG sin pérdida: lee los coeficientes DCT ya
//! cuantizados, los gira si hace falta y los vuelve a escribir con tablas de
//! Huffman óptimas. Nunca se calculan píxeles, así que no hay degradación (es
//! lo que hace `jpegtran`).
//!
//! Solo admite JPEG secuencial con Huffman de 8 bits, que es lo que escriben
//! las cámaras y los móviles. Lo demás (progresivo, aritmético...) devuelve
//! [`Unsupported`] y quien llama elige otra vía.

/// Por qué no se pudo transcodificar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unsupported {
    /// Otro tipo de JPEG, o datos dañados.
    Format,
    /// Girar exigiría mover bloques incompletos del borde.
    PartialBlocks,
}

type Result<T> = std::result::Result<T, Unsupported>;
const BAD: Unsupported = Unsupported::Format;

/// Posición natural (fila * 8 + columna) de cada coeficiente en zigzag.
#[rustfmt::skip]
const ZIGZAG: [usize; 64] = [
     0,  1,  8, 16,  9,  2,  3, 10, 17, 24, 32, 25, 18, 11,  4,  5,
    12, 19, 26, 33, 40, 48, 41, 34, 27, 20, 13,  6,  7, 14, 21, 28,
    35, 42, 49, 56, 57, 50, 43, 36, 29, 22, 15, 23, 30, 37, 44, 51,
    58, 59, 52, 45, 38, 31, 39, 46, 53, 60, 61, 54, 47, 55, 62, 63,
];

/// Coeficientes de un bloque de 8 x 8, en orden natural.
type Block = [i16; 64];

#[derive(Debug, Clone, PartialEq)]
struct Component {
    id: u8,
    /// Factores de muestreo horizontal y vertical.
    h: usize,
    v: usize,
    quant: u8,
    /// Bloques por fila y por columna, con el relleno hasta completar MCU.
    columns: usize,
    rows: usize,
    blocks: Vec<Block>,
}

#[derive(Debug, Clone, PartialEq)]
struct Coefficients {
    /// SOF0 o SOF1.
    sof: u8,
    width: usize,
    height: usize,
    /// En orden natural; `true` si se guarda con 16 bits.
    quant: [Option<([u16; 64], bool)>; 4],
    components: Vec<Component>,
}

/// Datos de la cabecera de imagen (SOF) de cualquier JPEG.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Frame {
    pub width: u32,
    pub height: u32,
    pub components: usize,
    /// El color va a resolución completa (4:4:4).
    pub full_chroma: bool,
}

/// Lee la cabecera SOF, de cualquier tipo de compresión.
pub fn frame(data: &[u8]) -> Option<Frame> {
    let mut pos = 2;
    loop {
        let (marker, body, next) = segment(data, pos)?;
        if matches!(marker, 0xC0..=0xCF) && !matches!(marker, 0xC4 | 0xC8 | 0xCC) {
            let count = usize::from(*body.get(5)?);
            let sampling = body.get(6..6 + count * 3)?.chunks(3).map(|c| c[1]);
            return Some(Frame {
                height: u32::from(be16(body, 1)?),
                width: u32::from(be16(body, 3)?),
                components: count,
                full_chroma: sampling.clone().all(|s| Some(s) == sampling.clone().next()),
            });
        }
        if marker == 0xDA || marker == 0xD9 {
            return None;
        }
        pos = next;
    }
}

/// `(marcador, contenido, posición del siguiente)`. Admite bytes `FF` de relleno.
pub(crate) fn segment(data: &[u8], mut pos: usize) -> Option<(u8, &[u8], usize)> {
    if *data.get(pos)? != 0xFF {
        return None;
    }
    while *data.get(pos)? == 0xFF {
        pos += 1;
    }
    let marker = data[pos];
    pos += 1;
    // Sin contenido: SOI, EOI, RSTn y TEM.
    if matches!(marker, 0xD0..=0xD9 | 0x01) {
        return Some((marker, &[], pos));
    }
    let length = usize::from(be16(data, pos)?);
    let body = data.get(pos + 2..pos + length)?;
    Some((marker, body, pos + length))
}

fn be16(data: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_be_bytes(data.get(at..at + 2)?.try_into().ok()?))
}

/// Reescribe el JPEG con tablas de Huffman óptimas y la orientación EXIF
/// `orientation` (1 a 8) aplicada. La salida solo conserva los segmentos que
/// hacen falta para mostrar la imagen (JFIF y Adobe).
pub fn transcode(data: &[u8], orientation: u8) -> Result<Vec<u8>> {
    let mut image = decode(data)?;
    if orientation != 1 {
        image = rotate(&image, orientation)?;
    }
    let output = encode(&image, data)?;
    // Comprobación barata y completa: los coeficientes escritos son los mismos.
    if decode(&output)? != image {
        return Err(BAD);
    }
    Ok(output)
}

// ---------------------------------------------------------------- lectura

struct HuffmanDecoder {
    /// `(longitud, símbolo)` indexado por los próximos 16 bits.
    table: Vec<(u8, u8)>,
}

impl HuffmanDecoder {
    fn new(counts: &[u8], symbols: &[u8]) -> Result<Self> {
        let mut table = vec![(0u8, 0u8); 1 << 16];
        let (mut code, mut next) = (0usize, symbols.iter());
        for (i, &count) in counts.iter().enumerate() {
            let free = 15 - i; // bits que siguen a un código de longitud i + 1
            for _ in 0..count {
                let symbol = *next.next().ok_or(BAD)?;
                let range = code << free..(code + 1) << free;
                table.get_mut(range).ok_or(BAD)?.fill((i as u8 + 1, symbol));
                code += 1;
            }
            code <<= 1;
        }
        Ok(Self { table })
    }
}

struct BitReader<'a> {
    data: &'a [u8],
    pos: usize,
    bits: u64,
    count: u32,
}

impl BitReader<'_> {
    /// Carga bytes hasta un marcador, quitando el `00` que sigue a cada `FF`.
    fn fill(&mut self) {
        while self.count <= 48 {
            let Some(&byte) = self.data.get(self.pos) else { return };
            if byte == 0xFF {
                if self.data.get(self.pos + 1) != Some(&0) {
                    return;
                }
                self.pos += 1;
            }
            self.pos += 1;
            self.bits = self.bits << 8 | u64::from(byte);
            self.count += 8;
        }
    }

    fn symbol(&mut self, huffman: &HuffmanDecoder) -> Result<u8> {
        if self.count < 16 {
            self.fill();
        }
        // Cerca del final puede haber menos de 16 bits: se completan con ceros
        // solo para consultar la tabla.
        let window = if self.count >= 16 {
            self.bits >> (self.count - 16)
        } else {
            self.bits << (16 - self.count)
        };
        let (length, symbol) = huffman.table[(window & 0xFFFF) as usize];
        if length == 0 || u32::from(length) > self.count {
            return Err(BAD);
        }
        self.count -= u32::from(length);
        Ok(symbol)
    }

    /// Un valor con signo de `size` bits (0 a 11).
    fn value(&mut self, size: u8) -> Result<i32> {
        if size == 0 {
            return Ok(0);
        }
        let size = u32::from(size);
        if self.count < size {
            self.fill();
            if self.count < size {
                return Err(BAD);
            }
        }
        self.count -= size;
        let raw = (self.bits >> self.count) as i32 & ((1 << size) - 1);
        Ok(if raw < 1 << (size - 1) { raw - (1 << size) + 1 } else { raw })
    }

    /// Descarta los bits de relleno y se coloca en el siguiente marcador.
    fn finish_segment(&mut self) -> Result<()> {
        self.fill();
        // Más de 7 bits sobrantes serían datos que no se han interpretado.
        if self.count > 7 || self.data.get(self.pos) != Some(&0xFF) {
            return Err(BAD);
        }
        (self.bits, self.count) = (0, 0);
        Ok(())
    }
}

fn read_block(
    bits: &mut BitReader,
    dc: &HuffmanDecoder,
    ac: &HuffmanDecoder,
    prediction: &mut i32,
    block: &mut Block,
) -> Result<()> {
    let size = bits.symbol(dc)?;
    if size > 11 {
        return Err(BAD);
    }
    *prediction += bits.value(size)?;
    block[0] = i16::try_from(*prediction).map_err(|_| BAD)?;
    let mut k = 1;
    while k < 64 {
        let symbol = bits.symbol(ac)?;
        let (run, size) = (usize::from(symbol >> 4), symbol & 15);
        if size == 0 {
            if run != 15 {
                break; // fin del bloque
            }
            k += 16;
            continue;
        }
        k += run;
        if k > 63 || size > 10 {
            return Err(BAD);
        }
        block[ZIGZAG[k]] = bits.value(size)? as i16;
        k += 1;
    }
    Ok(())
}

fn decode(data: &[u8]) -> Result<Coefficients> {
    let mut quant = [None; 4];
    let (mut dc, mut ac) = ([const { None }; 4], [const { None }; 4]);
    let mut restart = 0usize;
    let mut image: Option<Coefficients> = None;
    let mut scanned = Vec::new();
    let mut pos = 2;
    loop {
        let (marker, body, next) = segment(data, pos).ok_or(BAD)?;
        pos = next;
        match marker {
            0xD9 => break,
            0xDB if scanned.is_empty() => read_quant(body, &mut quant)?,
            0xDB => return Err(BAD),
            0xC4 => {
                let mut rest = body;
                while !rest.is_empty() {
                    let (head, tail) = rest.split_at_checked(17).ok_or(BAD)?;
                    let total: usize = head[1..].iter().map(|&c| usize::from(c)).sum();
                    let (symbols, tail) = tail.split_at_checked(total).ok_or(BAD)?;
                    let tables = if head[0] >> 4 == 0 { &mut dc } else { &mut ac };
                    let slot = tables.get_mut(usize::from(head[0] & 15)).ok_or(BAD)?;
                    *slot = Some(HuffmanDecoder::new(&head[1..], symbols)?);
                    rest = tail;
                }
            }
            0xDD => restart = usize::from(be16(body, 0).ok_or(BAD)?),
            0xC0 | 0xC1 if image.is_none() => image = Some(read_frame(marker, body)?),
            0xC0..=0xCF => return Err(BAD),
            0xDA => {
                let image = image.as_mut().ok_or(BAD)?;
                let mut bits = BitReader { data, pos, bits: 0, count: 0 };
                read_scan(image, body, &mut bits, &dc, &ac, restart, &mut scanned)?;
                pos = bits.pos;
            }
            _ => {}
        }
    }
    let mut image = image.ok_or(BAD)?;
    if scanned.len() != image.components.len() {
        return Err(BAD);
    }
    image.quant = quant;
    Ok(image)
}

fn read_quant(body: &[u8], quant: &mut [Option<([u16; 64], bool)>; 4]) -> Result<()> {
    let mut rest = body;
    while let Some((&head, tail)) = rest.split_first() {
        let wide = head >> 4 != 0;
        let (values, tail) = tail.split_at_checked(if wide { 128 } else { 64 }).ok_or(BAD)?;
        let mut table = [0u16; 64];
        for (k, &natural) in ZIGZAG.iter().enumerate() {
            table[natural] =
                if wide { be16(values, k * 2).ok_or(BAD)? } else { u16::from(values[k]) };
        }
        *quant.get_mut(usize::from(head & 15)).ok_or(BAD)? = Some((table, wide));
        rest = tail;
    }
    Ok(())
}

fn read_frame(sof: u8, body: &[u8]) -> Result<Coefficients> {
    let height = usize::from(be16(body, 1).ok_or(BAD)?);
    let width = usize::from(be16(body, 3).ok_or(BAD)?);
    let count = usize::from(*body.get(5).ok_or(BAD)?);
    let specs = body.get(6..6 + count * 3).ok_or(BAD)?;
    if body[0] != 8 || width == 0 || height == 0 || !(1..=4).contains(&count) {
        return Err(BAD);
    }
    let mut components: Vec<Component> = specs
        .chunks(3)
        .map(|c| Component {
            id: c[0],
            h: usize::from(c[1] >> 4),
            v: usize::from(c[1] & 15),
            quant: c[2],
            columns: 0,
            rows: 0,
            blocks: Vec::new(),
        })
        .collect();
    if components.iter().any(|c| !(1..=4).contains(&c.h) || !(1..=4).contains(&c.v)) {
        return Err(BAD);
    }
    if let [only] = components.as_mut_slice() {
        // Con un solo componente el muestreo no significa nada.
        (only.h, only.v) = (1, 1);
    }
    if components.iter().map(|c| c.h * c.v).sum::<usize>() > 10 {
        return Err(BAD); // no cabría en un único barrido intercalado
    }
    let mut image = Coefficients { sof, width, height, quant: [None; 4], components };
    let (columns, rows) = image.mcus();
    for c in &mut image.components {
        (c.columns, c.rows) = (columns * c.h, rows * c.v);
        c.blocks = vec![[0; 64]; c.columns * c.rows];
    }
    Ok(image)
}

impl Coefficients {
    fn sampling(&self) -> (usize, usize) {
        let max = |f: fn(&Component) -> usize| self.components.iter().map(f).max().unwrap_or(1);
        (max(|c| c.h), max(|c| c.v))
    }

    /// Unidades mínimas codificadas (MCU) por fila y por columna.
    fn mcus(&self) -> (usize, usize) {
        let (h, v) = self.sampling();
        (self.width.div_ceil(8 * h), self.height.div_ceil(8 * v))
    }
}

fn read_scan(
    image: &mut Coefficients,
    body: &[u8],
    bits: &mut BitReader,
    dc: &[Option<HuffmanDecoder>; 4],
    ac: &[Option<HuffmanDecoder>; 4],
    restart: usize,
    scanned: &mut Vec<usize>,
) -> Result<()> {
    let count = usize::from(*body.first().ok_or(BAD)?);
    let specs = body.get(1..1 + count * 2).ok_or(BAD)?;
    if count == 0 || body.get(1 + count * 2..) != Some(&[0, 63, 0]) {
        return Err(BAD);
    }
    let mut parts = Vec::new();
    for spec in specs.chunks(2) {
        let index = image.components.iter().position(|c| c.id == spec[0]).ok_or(BAD)?;
        if scanned.contains(&index) {
            return Err(BAD);
        }
        scanned.push(index);
        let table = |set: &'_ [Option<HuffmanDecoder>; 4], n: u8| {
            set.get(usize::from(n)).is_some_and(Option::is_some).then_some(usize::from(n)).ok_or(BAD)
        };
        parts.push((index, table(dc, spec[1] >> 4)?, table(ac, spec[1] & 15)?));
    }

    let (max_h, max_v) = image.sampling();
    let alone = parts.len() == 1;
    let (columns, rows) = if alone {
        // Un barrido de un solo componente no incluye los bloques de relleno.
        let c = &image.components[parts[0].0];
        ((image.width * c.h).div_ceil(8 * max_h), (image.height * c.v).div_ceil(8 * max_v))
    } else {
        image.mcus()
    };
    let mut predictions = [0i32; 4];
    for mcu in 0..columns * rows {
        if restart > 0 && mcu > 0 && mcu % restart == 0 {
            bits.finish_segment()?;
            let expected = 0xD0 + ((mcu / restart - 1) % 8) as u8;
            let (marker, _, next) = segment(bits.data, bits.pos).ok_or(BAD)?;
            if marker != expected {
                return Err(BAD);
            }
            bits.pos = next;
            predictions = [0; 4];
        }
        let (mx, my) = (mcu % columns, mcu / columns);
        for &(index, dc_table, ac_table) in &parts {
            let c = &mut image.components[index];
            let (h, v) = if alone { (1, 1) } else { (c.h, c.v) };
            for i in 0..h * v {
                let at = (my * v + i / h) * c.columns + mx * h + i % h;
                let (Some(dc), Some(ac)) = (&dc[dc_table], &ac[ac_table]) else {
                    return Err(BAD);
                };
                read_block(bits, dc, ac, &mut predictions[index], &mut c.blocks[at])?;
            }
        }
    }
    bits.finish_segment()
}

// ------------------------------------------------------------------- giro

/// Aplica una orientación EXIF. Reflejar un bloque equivale a cambiar el signo
/// de sus frecuencias impares, y trasponerlo, a trasponer sus coeficientes.
fn rotate(image: &Coefficients, orientation: u8) -> Result<Coefficients> {
    let (flip_x, flip_y, transpose) = match orientation {
        2 => (true, false, false),
        3 => (true, true, false),
        4 => (false, true, false),
        5 => (false, false, true),
        6 => (false, true, true),
        7 => (true, true, true),
        8 => (true, false, true),
        _ => return Err(BAD),
    };
    let (max_h, max_v) = image.sampling();
    // El borde derecho o inferior incompleto pasaría a ser el izquierdo o
    // superior, donde JPEG no puede recortarlo.
    if (flip_x && !image.width.is_multiple_of(8 * max_h))
        || (flip_y && !image.height.is_multiple_of(8 * max_v))
    {
        return Err(Unsupported::PartialBlocks);
    }
    let swap = |a, b| if transpose { (b, a) } else { (a, b) };
    let (width, height) = swap(image.width, image.height);
    let components = image
        .components
        .iter()
        .map(|c| {
            let (columns, rows) = swap(c.columns, c.rows);
            let (h, v) = swap(c.h, c.v);
            let blocks = (0..columns * rows)
                .map(|i| {
                    let (mut x, mut y) = swap(i % columns, i / columns);
                    if flip_x {
                        x = c.columns - 1 - x;
                    }
                    if flip_y {
                        y = c.rows - 1 - y;
                    }
                    let source = &c.blocks[y * c.columns + x];
                    let mut block = [0i16; 64];
                    for (at, &value) in source.iter().enumerate() {
                        let (row, column) = (at / 8, at % 8);
                        let negative = (flip_x && column % 2 == 1) ^ (flip_y && row % 2 == 1);
                        let (column, row) = swap(column, row);
                        block[row * 8 + column] = if negative { -value } else { value };
                    }
                    block
                })
                .collect();
            Component { id: c.id, h, v, quant: c.quant, columns, rows, blocks }
        })
        .collect();
    let mut quant = image.quant;
    if transpose {
        for (table, _) in quant.iter_mut().flatten() {
            *table = std::array::from_fn(|at| table[at % 8 * 8 + at / 8]);
        }
    }
    Ok(Coefficients { sof: image.sof, width, height, quant, components })
}

// --------------------------------------------------------------- escritura

/// Tabla de Huffman lista para escribir.
struct HuffmanEncoder {
    counts: [u8; 16],
    symbols: Vec<u8>,
    /// `(código, longitud)` de cada símbolo.
    codes: [(u16, u8); 256],
}

impl HuffmanEncoder {
    /// Códigos óptimos de 16 bits como máximo (ITU-T T.81, anexo K.2).
    fn new(frequencies: &[u32; 256]) -> Self {
        // El símbolo 256 reserva el código de todo unos, que JPEG prohíbe.
        let mut freq: Vec<u64> = frequencies.iter().map(|&f| u64::from(f)).chain([1]).collect();
        let mut size = [0usize; 257];
        let mut next: [Option<usize>; 257] = [None; 257];
        loop {
            // Los dos menos frecuentes; en un empate, el símbolo mayor.
            let mut order: [Option<usize>; 2] = [None; 2];
            for i in (0..257).filter(|&i| freq[i] > 0) {
                if order[0].is_none_or(|a| freq[i] <= freq[a]) {
                    order = [Some(i), order[0]];
                } else if order[1].is_none_or(|b| freq[i] <= freq[b]) {
                    order[1] = Some(i);
                }
            }
            let [Some(a), Some(b)] = order else { break };
            freq[a] += freq[b];
            freq[b] = 0;
            // Une las dos cadenas y alarga un bit todos sus símbolos.
            let mut at = a;
            loop {
                size[at] += 1;
                let Some(following) = next[at] else { break };
                at = following;
            }
            next[at] = Some(b);
            let mut at = Some(b);
            while let Some(i) = at {
                size[i] += 1;
                at = next[i];
            }
        }

        let mut bits = [0usize; 258];
        for &s in size.iter().filter(|&&s| s > 0) {
            bits[s] += 1;
        }
        // Recorta los códigos de más de 16 bits sin perder el prefijo.
        for i in (17..258).rev() {
            while bits[i] > 0 {
                let shorter = (1..i - 1).rev().find(|&j| bits[j] > 0).unwrap_or(1);
                bits[i] -= 2;
                bits[i - 1] += 1;
                bits[shorter + 1] += 2;
                bits[shorter] -= 1;
            }
        }
        // El código reservado es el último de la mayor longitud.
        if let Some(last) = (1..=16).rev().find(|&i| bits[i] > 0) {
            bits[last] -= 1;
        }

        let mut symbols: Vec<u8> = (0..=255u8).filter(|&s| size[usize::from(s)] > 0).collect();
        symbols.sort_by_key(|&s| size[usize::from(s)]); // orden estable
        let mut codes = [(0, 0); 256];
        let (mut code, mut pending) = (0u16, symbols.iter());
        for length in 1..=16u8 {
            for &symbol in pending.by_ref().take(bits[usize::from(length)]) {
                codes[usize::from(symbol)] = (code, length);
                code += 1;
            }
            code <<= 1;
        }
        Self { counts: std::array::from_fn(|i| bits[i + 1] as u8), symbols, codes }
    }
}

/// Recorre los bloques en el orden del archivo y entrega cada símbolo con sus
/// bits añadidos: `emit(tabla, símbolo, bits, cantidad)`. Las tablas son DC 0,
/// DC 1, AC 0 y AC 1.
fn each_symbol(image: &Coefficients, mut emit: impl FnMut(usize, u8, u16, u8)) {
    // Tamaño en bits de un valor y su representación; los negativos van en
    // complemento a uno.
    let split = |value: i32| {
        let size = (32 - value.unsigned_abs().leading_zeros()) as u8;
        let raw = if value < 0 { value - 1 } else { value };
        (size, (raw & ((1 << size) - 1)) as u16)
    };
    let (columns, rows) = image.mcus();
    let mut predictions = [0i32; 4];
    for mcu in 0..columns * rows {
        let (mx, my) = (mcu % columns, mcu / columns);
        for (index, c) in image.components.iter().enumerate() {
            let table = chroma_table(index);
            for i in 0..c.h * c.v {
                let at = (my * c.v + i / c.h) * c.columns + mx * c.h + i % c.h;
                let block = &c.blocks[at];
                let dc = i32::from(block[0]);
                let (size, raw) = split(dc - predictions[index]);
                predictions[index] = dc;
                emit(table, size, raw, size);
                let mut run = 0u8;
                for &natural in &ZIGZAG[1..] {
                    let value = block[natural];
                    if value == 0 {
                        run += 1;
                        continue;
                    }
                    while run > 15 {
                        emit(2 + table, 0xF0, 0, 0);
                        run -= 16;
                    }
                    let (size, raw) = split(i32::from(value));
                    emit(2 + table, run << 4 | size, raw, size);
                    run = 0;
                }
                if run > 0 {
                    emit(2 + table, 0, 0, 0);
                }
            }
        }
    }
}

/// El color comparte tabla; la luminancia (y la K de CMYK) usa la otra.
fn chroma_table(component: usize) -> usize {
    usize::from(matches!(component, 1 | 2))
}

pub(crate) fn push_segment(out: &mut Vec<u8>, marker: u8, body: &[u8]) {
    out.extend([0xFF, marker]);
    out.extend((body.len() as u16 + 2).to_be_bytes());
    out.extend(body);
}

fn encode(image: &Coefficients, original: &[u8]) -> Result<Vec<u8>> {
    let mut frequencies = [[0u32; 256]; 4];
    each_symbol(image, |table, symbol, _, _| frequencies[table][usize::from(symbol)] += 1);
    let tables = frequencies.each_ref().map(HuffmanEncoder::new);

    let mut out = Vec::with_capacity(original.len());
    out.extend([0xFF, 0xD8]);
    let mut pos = 2;
    while let Some((marker, body, next)) = segment(original, pos) {
        match marker {
            0xDA | 0xD9 => break,
            0xE0 if body.starts_with(b"JFIF\0") => push_segment(&mut out, marker, body),
            0xEE if body.starts_with(b"Adobe") => push_segment(&mut out, marker, body),
            _ => {}
        }
        pos = next;
    }
    for (id, table) in image.quant.iter().enumerate() {
        let Some((values, wide)) = table else { continue };
        let mut body = vec![u8::from(*wide) << 4 | id as u8];
        for &natural in &ZIGZAG {
            if *wide {
                body.extend(values[natural].to_be_bytes());
            } else {
                body.push(values[natural] as u8);
            }
        }
        push_segment(&mut out, 0xDB, &body);
    }
    let mut body = vec![8];
    body.extend((image.height as u16).to_be_bytes());
    body.extend((image.width as u16).to_be_bytes());
    body.push(image.components.len() as u8);
    for c in &image.components {
        body.extend([c.id, (c.h << 4 | c.v) as u8, c.quant]);
    }
    push_segment(&mut out, image.sof, &body);

    let mut body = Vec::new();
    let used = if image.components.len() > 1 { 2 } else { 1 };
    for (index, table) in tables.iter().enumerate().filter(|(i, _)| i % 2 < used) {
        body.push(((index as u8 / 2) << 4) | (index as u8 % 2));
        body.extend(table.counts);
        body.extend(&table.symbols);
    }
    push_segment(&mut out, 0xC4, &body);

    let mut body = vec![image.components.len() as u8];
    for (index, c) in image.components.iter().enumerate() {
        body.extend([c.id, chroma_table(index) as u8 * 0x11]);
    }
    body.extend([0, 63, 0]);
    push_segment(&mut out, 0xDA, &body);

    let (mut bits, mut count) = (0u64, 0u32);
    each_symbol(image, |table, symbol, raw, size| {
        let (code, length) = tables[table].codes[usize::from(symbol)];
        bits = (bits << length | u64::from(code)) << size | u64::from(raw);
        count += u32::from(length) + u32::from(size);
        while count >= 8 {
            count -= 8;
            let byte = (bits >> count) as u8;
            out.push(byte);
            if byte == 0xFF {
                out.push(0);
            }
        }
    });
    if count > 0 {
        // El último byte se completa con unos.
        let byte = (bits << (8 - count)) as u8 | ((1u16 << (8 - count)) - 1) as u8;
        out.push(byte);
        if byte == 0xFF {
            out.push(0);
        }
    }
    out.extend([0xFF, 0xD9]);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::metadata::Orientation;
    use image::{DynamicImage, ImageFormat, RgbImage};

    fn photo(width: u32, height: u32) -> RgbImage {
        RgbImage::from_fn(width, height, |x, y| {
            let wave = |a: f32, b: f32| (x as f32 / a).sin() * 60.0 + (y as f32 / b).cos() * 60.0;
            image::Rgb([(wave(9., 23.) + 128.) as u8, (wave(31., 7.) + 128.) as u8, (x * 3) as u8])
        })
    }

    fn jpeg(image: &RgbImage, subsampled: bool, progressive: bool) -> Vec<u8> {
        let mut c = mozjpeg::Compress::new(mozjpeg::ColorSpace::JCS_RGB);
        c.set_fastest_defaults();
        c.set_size(image.width() as usize, image.height() as usize);
        c.set_quality(90.0);
        let size = if subsampled { (2, 2) } else { (1, 1) };
        c.set_chroma_sampling_pixel_sizes(size, size);
        if progressive {
            c.set_progressive_mode();
        }
        let mut c = c.start_compress(Vec::new()).unwrap();
        c.write_scanlines(image).unwrap();
        c.finish().unwrap()
    }

    fn pixels(data: &[u8]) -> DynamicImage {
        image::load_from_memory_with_format(data, ImageFormat::Jpeg).unwrap()
    }

    #[test]
    fn optimiza_sin_cambiar_un_pixel() {
        // Dimensiones que no son múltiplo del bloque, con y sin submuestreo.
        for subsampled in [true, false] {
            let original = jpeg(&photo(203, 117), subsampled, false);
            let output = transcode(&original, 1).unwrap();
            assert!(output.len() < original.len(), "{} -> {}", original.len(), output.len());
            assert_eq!(pixels(&original), pixels(&output));
        }
    }

    #[test]
    fn gira_como_la_orientacion_exif() {
        let original = jpeg(&photo(208, 112), true, false);
        for exif in 1..=8 {
            let mut expected = pixels(&original);
            expected.apply_orientation(Orientation::from_exif(exif).unwrap());
            let turned = pixels(&transcode(&original, exif).unwrap());
            let (expected, turned) = (expected.to_rgb8(), turned.to_rgb8());
            assert_eq!(expected.dimensions(), turned.dimensions(), "orientación {exif}");
            // Los coeficientes son exactos; el redondeo al decodificar no es
            // simétrico y puede diferir en algún nivel.
            let total: u64 = expected.iter().zip(turned.iter()).map(|(a, b)| u64::from(a.abs_diff(*b))).sum();
            let mean = total as f64 / expected.len() as f64;
            assert!(mean < 1.0, "orientación {exif}: diferencia media {mean}");
        }
    }

    #[test]
    fn girar_y_deshacer_devuelve_los_mismos_coeficientes() {
        let image = decode(&jpeg(&photo(208, 112), true, false)).unwrap();
        for (there, back) in [(2, 2), (3, 3), (4, 4), (5, 5), (6, 8), (7, 7), (8, 6)] {
            assert_eq!(rotate(&rotate(&image, there).unwrap(), back).unwrap(), image, "{there}");
        }
    }

    #[test]
    fn rechaza_lo_que_no_puede_hacer_sin_perdida() {
        let partial = jpeg(&photo(203, 117), true, false);
        assert_eq!(transcode(&partial, 6), Err(Unsupported::PartialBlocks));
        assert!(transcode(&partial, 5).is_ok(), "trasponer no refleja ningún borde");
        assert_eq!(transcode(&jpeg(&photo(64, 64), true, true), 1), Err(BAD));
        // Truncado o con basura: error, nunca pánico.
        for end in (2..partial.len()).step_by(97) {
            assert!(transcode(&partial[..end], 1).is_err());
        }
    }

    #[test]
    fn limita_los_codigos_a_16_bits() {
        // Frecuencias de Fibonacci: el árbol de Huffman más profundo posible.
        let mut frequencies = [0u32; 256];
        let (mut a, mut b) = (1u32, 1u32);
        for f in &mut frequencies[..40] {
            *f = a;
            (a, b) = (b, a + b);
        }
        let table = HuffmanEncoder::new(&frequencies);
        assert_eq!(table.counts.iter().map(|&c| usize::from(c)).sum::<usize>(), 40);
        let kraft: f64 = table.codes.iter().filter(|c| c.1 > 0).map(|c| 0.5f64.powi(c.1.into())).sum();
        assert!(kraft < 1.0, "queda libre el código de todo unos");
        assert!(HuffmanDecoder::new(&table.counts, &table.symbols).is_ok());
    }
}
