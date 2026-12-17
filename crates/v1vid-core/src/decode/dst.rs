//! DST (Direct Stream Transfer) decoder: one compressed SACD frame in, DSD
//! bytes out.
//!
//! Ported from the reference decoder in `orpheic-decoders`
//! (`src/dstdecoder.cpp`), which implements ISO/IEC 14496-3:2009 Subpart 10,
//! clauses 10.5–10.7. The structure is kept close to the original: header
//! parsing, the arithmetic decoder and the 8-bit-at-a-time prediction tables.
//! Output is interleaved DSD, MSB first, which is what a DSDIFF `DST ` frame
//! holds once decompressed.
//!
//! Copyright (c) 2026 Georgios Kakavelakis, author of Orpheic
//! (<https://orpheic.com>). The original and this port are MIT-licensed; see
//! `THIRD_PARTY_NOTICES.md` for the full text.

const MAX_CH: usize = 6;
const MAX_SEG: usize = 8;
const MAX_PRED_ORDER: usize = 128;
const MAX_PTABLE_LEN: usize = 64;
const MAX_ELEM: usize = MAX_CH * MAX_SEG;
const ROWS: usize = MAX_PRED_ORDER / 4;
const TAB_STRIDE: usize = ROWS * 16;
const MAX_ABS_SUM: i32 = 32767;
const MAX_BYTES_PER_CHANNEL: usize = 1 << 20;

const CCPC8: [[i32; 3]; 3] = [[-8, 0, 0], [-16, 8, 0], [-9, -5, 6]];
const PCPC: [[i32; 3]; 3] = [[-1, 0, 0], [-2, 1, 0], [-3, 3, -1]];
const CCPO: [usize; 3] = [1, 2, 3];
const PCPO: [usize; 3] = [1, 2, 3];

/// DSD bytes written in place of a frame the decoder refuses. 0x00 is not
/// silence in DSD, it is a full-scale DC offset; 0x69 is the silence pattern.
pub const DSD_SILENCE: u8 = 0x69;

/// Bytes per channel in one DST frame: 1/75 s of DSD.
pub fn frame_bytes_per_channel(sample_rate: u32) -> Option<usize> {
    if sample_rate < 2_822_400 || sample_rate % 2_822_400 != 0 {
        return None;
    }
    let bytes = sample_rate as usize / 8 / 75;
    (bytes > 0 && bytes <= MAX_BYTES_PER_CHANNEL).then_some(bytes)
}

#[derive(Clone, Copy, Default)]
struct Entry {
    w: [u64; 2],
}

#[derive(Clone, Copy, Default)]
struct Lanes {
    lo: u64,
    hi: u64,
}

#[inline(always)]
fn lanes_add(a: Lanes, e: &Entry) -> Lanes {
    Lanes {
        lo: a.lo.wrapping_add(e.w[0]),
        hi: a.hi.wrapping_add(e.w[1]),
    }
}

struct BitReader<'a> {
    data: &'a [u8],
    nbits: i64,
    pos: i64,
}

impl<'a> BitReader<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self {
            data,
            nbits: data.len() as i64 * 8,
            pos: 0,
        }
    }

    fn overrun(&self) -> bool {
        self.pos > self.nbits
    }

    fn bit(&mut self) -> u32 {
        if self.pos >= self.nbits {
            self.pos += 1;
            return 0;
        }
        let bit = (self.data[(self.pos >> 3) as usize] >> (7 - (self.pos & 7))) & 1;
        self.pos += 1;
        bit as u32
    }

    fn bits(&mut self, count: u32) -> u32 {
        let mut value = 0u32;
        for _ in 0..count {
            value = (value << 1) | self.bit();
        }
        value
    }
}

fn nbits_for(value: i32) -> u32 {
    let mut n = 0u32;
    while (1i64 << n) <= value as i64 {
        n += 1;
    }
    n
}

#[derive(Clone, Copy, Default)]
struct Seg {
    nr: usize,
    start: [i32; MAX_SEG + 1],
    elem: [i32; MAX_SEG],
}

fn read_channel_seg(
    br: &mut BitReader,
    seg: &mut Seg,
    frame_len: i32,
    min_seg: i32,
    res: &mut i32,
    res_read: &mut bool,
) {
    seg.nr = 1;
    seg.start[0] = 0;
    let mut eoc = br.bit();
    while eoc == 0 && seg.nr < MAX_SEG {
        if !*res_read {
            *res = br.bits(13) as i32;
            *res_read = true;
        }
        let range = (frame_len - seg.start[seg.nr - 1] - min_seg) / (*res).max(1);
        let sl = br.bits(nbits_for(range)) as i32;
        let seg_len = *res * sl;
        seg.start[seg.nr] = seg.start[seg.nr - 1] + seg_len;
        seg.nr += 1;
        eoc = br.bit();
    }
    seg.start[seg.nr] = frame_len;
}

fn read_seg_alloc(
    br: &mut BitReader,
    seg: &mut [Seg],
    channels: usize,
    frame_len: i32,
    min_seg: i32,
) {
    let mut res = 1;
    let mut res_read = false;
    let same = br.bit();
    if same == 0 {
        for channel_seg in seg.iter_mut().take(channels + 1).skip(1) {
            read_channel_seg(br, channel_seg, frame_len, min_seg, &mut res, &mut res_read);
        }
    } else {
        read_channel_seg(br, &mut seg[1], frame_len, min_seg, &mut res, &mut res_read);
        for channel in 2..=channels {
            seg[channel] = seg[1];
        }
    }
}

fn read_channel_map(br: &mut BitReader, seg: &mut Seg, nr_elem: &mut i32) {
    let slots = seg.nr;
    for slot in seg.elem.iter_mut().take(slots) {
        let e = br.bits(nbits_for(*nr_elem)) as i32;
        *slot = e;
        if e == *nr_elem {
            *nr_elem += 1;
        }
    }
}

fn read_maps(br: &mut BitReader, seg: &mut [Seg], channels: usize) -> i32 {
    let mut nr_elem = 0;
    let same = br.bit();
    if same == 0 {
        for channel_seg in seg.iter_mut().take(channels + 1).skip(1) {
            read_channel_map(br, channel_seg, &mut nr_elem);
        }
    } else {
        read_channel_map(br, &mut seg[1], &mut nr_elem);
        let first = seg[1].elem;
        for channel_seg in seg.iter_mut().take(channels + 1).skip(2) {
            channel_seg.elem = first;
        }
    }
    nr_elem
}

fn seg_of(seg: &Seg, n: i32) -> usize {
    let byte = n >> 3;
    for slot in 0..seg.nr {
        if byte >= seg.start[slot] && byte < seg.start[slot + 1] {
            return slot;
        }
    }
    seg.nr - 1
}

#[derive(Clone, Copy, Default)]
struct Filter {
    p4: [u64; 5],
    s: i32,
    n: i32,
    rows: usize,
    steps: usize,
}

#[inline(always)]
fn load_be64(data: &[u8]) -> u64 {
    u64::from_be_bytes(data[..8].try_into().unwrap())
}

struct Arithmetic<'a> {
    v: u64,
    avail: i32,
    a: u32,
    input: &'a [u8],
    in_bytes: i64,
    next: i64,
}

impl<'a> Arithmetic<'a> {
    #[inline(always)]
    fn refill(&mut self) {
        if self.next + 8 <= self.in_bytes {
            let nb = ((51 - self.avail) >> 3) as usize;
            let w = load_be64(&self.input[self.next as usize..]);
            self.v |= (w >> (64 - 8 * nb as i32)) << (51 - self.avail - 8 * nb as i32);
            self.avail += 8 * nb as i32;
            self.next += nb as i64;
        } else {
            while self.avail <= 43 {
                let byte = if self.next < self.in_bytes {
                    self.input[self.next as usize] as u64
                } else {
                    0
                };
                self.next += 1;
                self.v |= byte << (43 - self.avail);
                self.avail += 8;
            }
        }
    }

    /// Returns 1 when `C < A - Q` (E = 0), 0 otherwise: the inverse of E.
    #[inline(always)]
    fn decode(&mut self, p: u32) -> u32 {
        let k = (self.a >> 8) | ((self.a >> 7) & 1);
        let q = k * p;
        let d = self.a - q;
        let t = (d as u64) << 51;
        let diff = self.v.wrapping_sub(t);
        let lt = diff >> 63;
        self.v = diff.wrapping_add(t & 0u64.wrapping_sub(lt));
        self.a = q.wrapping_add((d.wrapping_sub(q)) & 0u32.wrapping_sub(lt as u32));
        let shift = norm_shift(self.a);
        self.a <<= shift;
        self.v <<= shift;
        self.avail -= shift as i32;
        if self.avail < 8 {
            self.refill();
        }
        lt as u32
    }
}

#[inline(always)]
fn norm_shift(a: u32) -> u32 {
    11 - (31 ^ a.leading_zeros())
}

#[inline(always)]
fn cell<'a>(chan: &Chan, tab: &'a [Entry], k: usize, row: usize) -> &'a Entry {
    let w = if k < 16 { chan.rlo } else { chan.rhi };
    let nibble = if k & 15 == 0 {
        (w << 4) & 0xF0
    } else {
        (w >> (4 * (k & 15) - 4)) & 0xF0
    };
    &tab[chan.tab + row * 16 + (nibble >> 4) as usize]
}

struct Chan {
    acc: Lanes,
    rlo: u64,
    rhi: u64,
    wlo: u64,
    whi: u64,
    tab: usize,
    ptable: usize,
    p4: [u64; 5],
    s: i32,
    half_until: i32,
    steps: usize,
    r: u64,
}

impl Chan {
    fn new() -> Self {
        Self {
            acc: Lanes::default(),
            rlo: 0xAAAA_AAAA_AAAA_AAAA,
            rhi: 0xAAAA_AAAA_AAAA_AAAA,
            wlo: 0,
            whi: 0,
            tab: 0,
            ptable: 0,
            p4: [0; 5],
            s: 0,
            half_until: 0,
            steps: 0,
            r: 0,
        }
    }

    #[inline(always)]
    fn lookups(&mut self, tab: &[Entry], j: usize) {
        if j == 0 {
            self.acc = Lanes::default();
        }
        if j < self.steps {
            let mut a = self.acc;
            a = lanes_add(a, cell(self, tab, 4 * j, 4 * j + 2));
            a = lanes_add(a, cell(self, tab, 4 * j + 1, 4 * j + 3));
            if j < 7 {
                a = lanes_add(a, cell(self, tab, 4 * j + 2, 4 * j + 4));
                a = lanes_add(a, cell(self, tab, 4 * j + 3, 4 * j + 5));
            }
            self.acc = a;
        }
        if j == 7 {
            let mut a = self.acc;
            a = lanes_add(a, &tab[self.tab + 16 + ((self.r >> 3) & 15) as usize]);
            a = lanes_add(a, &tab[self.tab + ((self.r << 1) & 15) as usize]);
            self.acc = a;
        }
    }

    #[inline(always)]
    fn start_stretch(&mut self, tab: &[Entry], rows: usize) {
        let mut a = Lanes::default();
        for g in 0..rows {
            let w = if g < 16 { self.rlo } else { self.rhi };
            a = lanes_add(
                a,
                &tab[self.tab + g * 16 + ((w >> (4 * (g & 15))) & 15) as usize],
            );
        }
        self.wlo = a.lo;
        self.whi = a.hi;
    }
}

fn build_filter(tab: &mut [Entry], coef: &[i32], n: i32, filter: &mut Filter) {
    let mut c = [0i32; MAX_PRED_ORDER + 16];
    let mut s = 0;
    for (i, value) in c.iter_mut().enumerate() {
        *value = if (i as i32) < n { coef[i] } else { 0 };
        s += value.abs();
    }

    let rows = ((n + 3) >> 2) as usize;
    let steps = if rows <= 2 { 0 } else { (rows + 1) >> 2 };

    filter.s = s;
    filter.n = n;
    filter.rows = rows;
    filter.steps = steps;

    for k in 0..5 {
        let mut v = 0u64;
        for t in 0..4 {
            v = v.wrapping_add(((2 * c[k + t]) as i64 as u64) << (16 * t));
        }
        filter.p4[k] = v;
    }

    if s > MAX_ABS_SUM {
        return;
    }

    let mut k0 = [0i32; 8];
    for p in 1..8 {
        k0[p] = k0[p - 1] + if c[p - 1] < 0 { -2 * c[p - 1] } else { 0 };
    }

    for g in 0..rows {
        let mut e = [[0i32; 8]; 16];
        for p in 0..8 {
            let mut v = if g == 0 { k0[p] } else { 0 };
            for t in 0..4 {
                let x = c[4 * g + t + p];
                v += if x < 0 { -2 * x } else { 0 };
            }
            e[0][p] = v;
        }
        for t in 0..4 {
            let half = 1usize << t;
            for x in 0..half {
                for p in 0..8 {
                    e[half + x][p] = e[x][p] + 2 * c[4 * g + t + p];
                }
            }
        }
        for x in 0..16 {
            let mut lo = 0u64;
            let mut hi = 0u64;
            for p in 0..4 {
                lo |= (e[x][p] as u32 as u64) << (16 * p);
                hi |= (e[x][p + 4] as u32 as u64) << (16 * p);
            }
            tab[g * 16 + x] = Entry { w: [lo, hi] };
        }
    }

    let pad = if steps == 8 {
        ROWS
    } else if steps > 0 {
        4 * steps + 2
    } else {
        2
    };
    for g in rows..pad {
        for x in 0..16 {
            tab[g * 16 + x] = Entry::default();
        }
    }
}

struct Frame<'a> {
    channels: usize,
    frame_len: i32,
    fseg: &'a [Seg],
    pseg: &'a [Seg],
    pred_order: &'a [i32],
    coef: &'a [i32],
    filter: &'a [Filter],
    tab: &'a [Entry],
    p8: &'a [u8],
    half_prob: &'a [i32],
    brk: &'a [i32],
}

#[allow(clippy::too_many_arguments)]
fn run_bytes(
    ad: &mut Arithmetic,
    chans: &mut [Chan],
    channels: usize,
    tab: &[Entry],
    p8: &[u8],
    out: &mut [u8],
    b0: i32,
    b1: i32,
) {
    for by in b0..b1 {
        for j in 0..8 {
            let n = by * 8 + j as i32;
            for chan in chans.iter_mut().take(channels) {
                chan.step_with_table(tab, p8, ad, n, j);
            }
        }
        for ch in 0..channels {
            out[by as usize * channels + ch] = chans[ch].rlo as u8;
        }
    }
}

impl Chan {
    #[inline(always)]
    fn step_with_table(&mut self, tab: &[Entry], p8: &[u8], ad: &mut Arithmetic, n: i32, j: usize) {
        let w = if j < 4 { self.wlo } else { self.whi };
        let z = (w as u32 & 0xFFFF) as i32 - self.s;
        let neg = ((z as u32) >> 31) as u64;
        let mut idx = (z.unsigned_abs() as usize) >> 3;
        if idx > MAX_PTABLE_LEN - 1 {
            idx = MAX_PTABLE_LEN - 1;
        }
        let mut probability = p8[self.ptable + idx] as u32;
        if n < self.half_until {
            probability = 128;
        }
        self.lookups(tab, j);
        let x = ad.decode(probability) as u64 ^ neg;
        let m = 0u64.wrapping_sub(x);
        if j < 3 {
            self.wlo = (w >> 16).wrapping_add(self.p4[0] & m);
            self.whi = self.whi.wrapping_add(self.p4[3 - j] & m);
        } else if j == 3 {
            self.whi = self.whi.wrapping_add(self.p4[0] & m);
        } else if j < 7 {
            self.whi = (w >> 16).wrapping_add(self.p4[0] & m);
        }
        if j == 0 {
            self.r = x;
        } else if j < 7 {
            self.r = (self.r << 1) | x;
        } else {
            let byte = (self.r << 1) | x;
            self.wlo = self.acc.lo.wrapping_add(self.p4[0] & m);
            self.whi = self.acc.hi.wrapping_add(self.p4[4] & m);
            self.rhi = (self.rhi << 8) | (self.rlo >> 56);
            self.rlo = (self.rlo << 8) | byte;
        }
    }
}

fn reconstruct(ad: &mut Arithmetic, frame: &Frame, out: &mut [u8]) {
    let channels = frame.channels;
    let mut chans = std::array::from_fn::<Chan, MAX_CH, _>(|_| Chan::new());

    for r in 0..frame.brk.len().saturating_sub(1) {
        let b0 = frame.brk[r];
        let b1 = frame.brk[r + 1];
        for ch in 0..channels {
            let fs = frame.fseg[ch + 1].elem[seg_of(&frame.fseg[ch + 1], b0 * 8)] as usize;
            let ps = frame.pseg[ch + 1].elem[seg_of(&frame.pseg[ch + 1], b0 * 8)] as usize;
            let filter = frame.filter[fs];
            let chan = &mut chans[ch];
            chan.tab = fs * TAB_STRIDE;
            chan.ptable = ps * MAX_PTABLE_LEN;
            chan.p4 = filter.p4;
            chan.s = filter.s;
            chan.half_until = if frame.half_prob[ch + 1] == 1 {
                filter.n
            } else {
                0
            };
            chan.steps = filter.steps;
            chan.start_stretch(frame.tab, filter.rows);
        }
        run_bytes(
            ad,
            &mut chans[..channels],
            channels,
            frame.tab,
            frame.p8,
            out,
            b0,
            b1,
        );
    }
}

fn reconstruct_slow(ad: &mut Arithmetic, frame: &Frame, out: &mut [u8]) {
    let channels = frame.channels;
    let mut lo = [0xAAAA_AAAA_AAAA_AAAAu64; MAX_CH];
    let mut hi = [0xAAAA_AAAA_AAAA_AAAAu64; MAX_CH];

    for b in 0..frame.frame_len {
        let mut coefs = [0usize; MAX_CH];
        let mut ptables = [0usize; MAX_CH];
        let mut orders = [0i32; MAX_CH];
        for ch in 0..channels {
            let fs = frame.fseg[ch + 1].elem[seg_of(&frame.fseg[ch + 1], b * 8)] as usize;
            let ps = frame.pseg[ch + 1].elem[seg_of(&frame.pseg[ch + 1], b * 8)] as usize;
            coefs[ch] = fs * MAX_PRED_ORDER;
            ptables[ch] = ps * MAX_PTABLE_LEN;
            orders[ch] = frame.pred_order[fs];
        }
        for bit in 0..8 {
            let n = b * 8 + bit;
            for ch in 0..channels {
                let mut z = 0i32;
                for i in 0..orders[ch] {
                    let w = if i < 64 { lo[ch] } else { hi[ch] };
                    let coefficient = frame.coef[coefs[ch] + i as usize];
                    z += if (w >> (i & 63)) & 1 == 1 {
                        coefficient
                    } else {
                        -coefficient
                    };
                }
                let neg = (z < 0) as u32;
                let mut idx = (z.unsigned_abs() as usize) >> 3;
                if idx > MAX_PTABLE_LEN - 1 {
                    idx = MAX_PTABLE_LEN - 1;
                }
                let mut probability = frame.p8[ptables[ch] + idx] as u32;
                if frame.half_prob[ch + 1] == 1 && n < orders[ch] {
                    probability = 128;
                }
                let x = ad.decode(probability) ^ neg;
                hi[ch] = (hi[ch] << 1) | (lo[ch] >> 63);
                lo[ch] = (lo[ch] << 1) | x as u64;
            }
        }
        for ch in 0..channels {
            out[b as usize * channels + ch] = lo[ch] as u8;
        }
    }
}

/// Reusable DST frame decoder. Allocation grows once and is then reused for
/// every frame of a file.
pub struct DstDecoder {
    channels: usize,
    coef: Vec<i32>,
    pone: Vec<i32>,
    p8: Vec<u8>,
    tab: Vec<Entry>,
}

impl DstDecoder {
    pub fn new(channels: usize) -> Option<Self> {
        if !(1..=MAX_CH).contains(&channels) {
            return None;
        }
        Some(Self {
            channels,
            coef: vec![0; MAX_ELEM * MAX_PRED_ORDER],
            pone: vec![128; MAX_ELEM * MAX_PTABLE_LEN],
            p8: vec![128; MAX_ELEM * MAX_PTABLE_LEN],
            tab: vec![Entry::default(); MAX_ELEM * TAB_STRIDE],
        })
    }

    /// Decodes one DST frame into `out`, interleaved DSD, MSB first.
    ///
    /// `out` must be `channels * bytes_per_channel` long. Returns `false` when
    /// the frame is malformed and `out` must then be ignored (callers
    /// substitute [`DSD_SILENCE`]); a successful decode overwrites every byte.
    ///
    /// The body follows ISO/IEC 14496-3 clause 10.5 and is split along the same
    /// seams as the specification: frame header, segment allocation, prediction
    /// coefficients, probability tables, then the arithmetic-coded payload. Each
    /// step is a method below, so a malformed frame points at the field that
    /// broke instead of one 300-line function.
    pub fn decode_frame(&mut self, input: &[u8], out: &mut [u8], bytes_per_channel: usize) -> bool {
        let channels = self.channels;
        let frame_len = bytes_per_channel;
        if frame_len > MAX_BYTES_PER_CHANNEL || out.len() < frame_len * channels {
            return false;
        }

        let mut br = BitReader::new(input);
        // Processing mode 0 means the frame is stored, not predicted.
        if br.bit() == 0 {
            return copy_raw_frame(input, out, frame_len * channels);
        }

        let (mut fseg, mut pseg) = read_segments(&mut br, channels, frame_len);
        let (nr_filters, nr_ptables) =
            read_filter_and_table_maps(&mut br, &mut fseg, &mut pseg, channels);
        if !maps_in_range(&fseg, &pseg, channels, nr_filters, nr_ptables) {
            return false;
        }

        let mut half_prob = [0i32; MAX_CH + 1];
        for slot in half_prob.iter_mut().take(channels + 1).skip(1) {
            *slot = br.bit() as i32;
        }

        let Some(pred_order) = self.read_coefficients(&mut br, nr_filters) else {
            return false;
        };
        let Some(pt_len) = self.read_probability_tables(&mut br, nr_ptables) else {
            return false;
        };

        if br.overrun() {
            return false;
        }

        let p_dst_x = p_dst_x(self.coef[0]);
        let Some(c0) = read_c0(&mut br) else {
            return false;
        };

        self.expand_p8(&pt_len, nr_ptables);
        let (filters, slow) = self.build_filters(nr_filters, &pred_order);
        let brk = collect_breakpoints(&fseg, &pseg, channels, frame_len);

        let frame = Frame {
            channels,
            frame_len: frame_len as i32,
            fseg: &fseg,
            pseg: &pseg,
            pred_order: &pred_order,
            coef: &self.coef,
            filter: &filters,
            tab: &self.tab,
            p8: &self.p8,
            half_prob: &half_prob,
            brk: &brk,
        };

        let mut arith = Arithmetic {
            v: (c0 as u64) << 51,
            avail: 0,
            a: 4095,
            input,
            in_bytes: input.len() as i64,
            next: 0,
        };
        // The arithmetic decoder starts on the byte after the bit fields.
        while br.pos & 7 != 0 {
            arith.v |= (br.bit() as u64) << (50 - arith.avail);
            arith.avail += 1;
        }
        arith.next = br.pos >> 3;
        arith.refill();
        arith.decode(p_dst_x);

        if slow {
            reconstruct_slow(&mut arith, &frame, out);
        } else {
            reconstruct(&mut arith, &frame, out);
        }
        true
    }

    /// Reads the segment allocation and the per-filter prediction coefficients.
    ///
    /// A filter's coefficients are either sent as 9-bit values or predicted
    /// from the previous ones with CCPC8; the second form is the only place a
    /// frame can run out of input, hence the `Option`.
    fn read_coefficients(
        &mut self,
        br: &mut BitReader,
        nr_filters: i32,
    ) -> Option<[i32; MAX_ELEM]> {
        let mut pred_order = [0i32; MAX_ELEM];

        for (f, order_slot) in pred_order.iter_mut().enumerate().take(nr_filters as usize) {
            let base = f * MAX_PRED_ORDER;
            let order = br.bits(7) as i32 + 1;
            *order_slot = order;

            if br.bit() == 0 {
                for i in 0..order as usize {
                    self.coef[base + i] = read_signed_9(br);
                }
            } else if !self.read_predicted_coefficients(br, base, order) {
                return None;
            }
        }

        for (f, &order) in pred_order.iter().enumerate().take(nr_filters as usize) {
            let base = f * MAX_PRED_ORDER;
            for i in 0..order as usize {
                self.coef[base + i] = self.coef[base + i].clamp(-256, 255);
            }
        }

        Some(pred_order)
    }

    /// The CCPC8 form: a short explicit prefix, then deltas against the already
    /// decoded coefficients.
    fn read_predicted_coefficients(&mut self, br: &mut BitReader, base: usize, order: i32) -> bool {
        let method = br.bits(2) as usize;
        if method > 2 {
            return false;
        }

        let ccpo = CCPO[method];
        if (order as usize) < ccpo {
            return false;
        }
        for i in 0..ccpo {
            self.coef[base + i] = read_signed_9(br);
        }

        let ccm = br.bits(3);
        for i in ccpo..order as usize {
            let Some(delta) = read_delta(br, ccm) else {
                return false;
            };

            let mut d8 = 0i64;
            for t in 0..ccpo {
                d8 += CCPC8[method][t] as i64 * self.coef[base + i - t - 1] as i64;
            }

            let mut c = delta as i64;
            if d8 >= 0 {
                c -= (d8 + 4) / 8;
            } else {
                c += (-d8 + 3) / 8;
            }
            self.coef[base + i] = c.clamp(i32::MIN as i64, i32::MAX as i64) as i32;
        }

        true
    }

    /// Reads the prediction probability tables and returns their lengths.
    fn read_probability_tables(
        &mut self,
        br: &mut BitReader,
        nr_ptables: i32,
    ) -> Option<[usize; MAX_ELEM]> {
        let mut pt_len = [0usize; MAX_ELEM];

        for (t, len_slot) in pt_len.iter_mut().enumerate().take(nr_ptables as usize) {
            let base = t * MAX_PTABLE_LEN;
            let len = br.bits(6) as usize + 1;
            *len_slot = len;

            // A one-entry table is the flat 128 prior; nothing follows it.
            if len == 1 {
                self.pone[base] = 128;
                continue;
            }

            if br.bit() == 0 {
                for e in 0..len {
                    self.pone[base + e] = br.bits(7) as i32 + 1;
                }
            } else if !self.read_predicted_table(br, base, len) {
                return None;
            }
        }

        Some(pt_len)
    }

    /// The PCPC form of a probability table, the table counterpart of
    /// [`Self::read_predicted_coefficients`].
    fn read_predicted_table(&mut self, br: &mut BitReader, base: usize, len: usize) -> bool {
        let method = br.bits(2) as usize;
        if method > 2 {
            return false;
        }

        let pcpo = PCPO[method];
        if len < pcpo {
            return false;
        }
        for e in 0..pcpo {
            self.pone[base + e] = br.bits(7) as i32 + 1;
        }

        let pcm = br.bits(3);
        for e in pcpo..len {
            let Some(delta) = read_delta(br, pcm) else {
                return false;
            };

            let mut value = delta;
            for tap in 0..pcpo {
                value -= PCPC[method][tap] * self.pone[base + e - tap - 1];
            }
            self.pone[base + e] = value.clamp(1, 128);
        }

        true
    }

    /// Repeats each table's last entry up to the full row width, which is what
    /// `run_bytes` indexes without a bounds check.
    fn expand_p8(&mut self, pt_len: &[usize], nr_ptables: i32) {
        for (t, &len) in pt_len.iter().enumerate().take(nr_ptables as usize) {
            let base = t * MAX_PTABLE_LEN;
            for e in 0..MAX_PTABLE_LEN {
                self.p8[base + e] = self.pone[base + e.min(len - 1)] as u8;
            }
        }
    }

    /// Builds each filter's lookup table. `slow` selects the reference
    /// reconstructor when a coefficient sum could overflow the fast path.
    fn build_filters(&mut self, nr_filters: i32, pred_order: &[i32]) -> ([Filter; MAX_ELEM], bool) {
        let mut filters = [Filter::default(); MAX_ELEM];
        let mut slow = false;

        for f in 0..nr_filters as usize {
            let base = f * MAX_PRED_ORDER;
            let tab = &mut self.tab[f * TAB_STRIDE..(f + 1) * TAB_STRIDE];
            build_filter(
                tab,
                &self.coef[base..base + MAX_PRED_ORDER],
                pred_order[f],
                &mut filters[f],
            );
            if filters[f].s > MAX_ABS_SUM {
                slow = true;
            }
        }

        (filters, slow)
    }
}

/// Stored (uncompressed) frame: the payload is the DSD bytes verbatim.
fn copy_raw_frame(input: &[u8], out: &mut [u8], want: usize) -> bool {
    if input.is_empty() || input.len() - 1 < want {
        return false;
    }
    out[..want].copy_from_slice(&input[1..1 + want]);
    true
}

/// Segment allocation for both the filter and the probability table maps.
fn read_segments(
    br: &mut BitReader,
    channels: usize,
    frame_len: usize,
) -> ([Seg; MAX_CH + 1], [Seg; MAX_CH + 1]) {
    let mut fseg = [Seg::default(); MAX_CH + 1];
    let mut pseg = [Seg::default(); MAX_CH + 1];

    read_seg_alloc(br, &mut fseg, channels, frame_len as i32, 128);
    if br.bit() == 0 {
        read_seg_alloc(br, &mut pseg, channels, frame_len as i32, 4);
    } else {
        pseg[1..=channels].copy_from_slice(&fseg[1..=channels]);
    }

    (fseg, pseg)
}

/// The filter and table element maps, plus the `nr_elem` counters the spec
/// calls `NrFilters` / `NrPtables`. One bit says whether the table map repeats
/// the filter map.
fn read_filter_and_table_maps(
    br: &mut BitReader,
    fseg: &mut [Seg],
    pseg: &mut [Seg],
    channels: usize,
) -> (i32, i32) {
    if br.bit() == 0 {
        let filters = read_maps(br, fseg, channels);
        let tables = read_maps(br, pseg, channels);
        (filters, tables)
    } else {
        let filters = read_maps(br, fseg, channels);
        for ch in 1..=channels {
            let count = fseg[ch].nr;
            pseg[ch].elem[..count].copy_from_slice(&fseg[ch].elem[..count]);
        }
        (filters, filters)
    }
}

/// Element indices are used to index the filter and table arrays later, so an
/// out-of-range one has to be rejected here rather than clamped.
fn maps_in_range(
    fseg: &[Seg],
    pseg: &[Seg],
    channels: usize,
    nr_filters: i32,
    nr_ptables: i32,
) -> bool {
    for ch in 1..=channels {
        if fseg[ch]
            .elem
            .iter()
            .take(fseg[ch].nr)
            .any(|&elem| elem < 0 || elem >= nr_filters)
        {
            return false;
        }
        if pseg[ch]
            .elem
            .iter()
            .take(pseg[ch].nr)
            .any(|&elem| elem < 0 || elem >= nr_ptables)
        {
            return false;
        }
    }

    (1..=MAX_ELEM as i32).contains(&nr_filters) && (1..=MAX_ELEM as i32).contains(&nr_ptables)
}

/// A 9-bit two's-complement coefficient or table entry.
fn read_signed_9(br: &mut BitReader) -> i32 {
    let v = br.bits(9) as i32;
    if v & 0x100 != 0 { v - 512 } else { v }
}

/// The run-length + sign delta shared by coefficients and probability tables.
fn read_delta(br: &mut BitReader, bits: u32) -> Option<i32> {
    let mut run = 0i32;
    while br.bit() == 0 {
        run += 1;
        if run > 1024 || br.overrun() {
            return None;
        }
    }

    let lsbs = br.bits(bits) as i32;
    let mut delta = (run << bits) + lsbs;
    if delta != 0 && br.bit() == 1 {
        delta = -delta;
    }
    Some(delta)
}

/// The initial arithmetic-decoder probability, taken from the low 7 bits of the
/// first coefficient.
fn p_dst_x(coef0: i32) -> u32 {
    let c00 = coef0 & 0x1FF;
    let mut v = 0u32;
    for b in 0..=6 {
        v = (v << 1) | ((c00 >> b) & 1) as u32;
    }
    v + 1
}

/// The 13-bit arithmetic-decoder code word. 4095 is the reserved "invalid"
/// value, so it is rejected rather than fed into the decoder.
fn read_c0(br: &mut BitReader) -> Option<u32> {
    let mut c0 = 0u32;
    for _ in 0..=12 {
        c0 = (c0 << 1) | br.bit();
    }

    (c0 < 4095).then_some(c0)
}

/// The byte positions where the prediction tables change, sorted and unique.
/// Shared segment boundaries appear in both maps, so duplicates are the norm.
fn collect_breakpoints(fseg: &[Seg], pseg: &[Seg], channels: usize, frame_len: usize) -> Vec<i32> {
    if frame_len == 0 {
        return Vec::new();
    }

    let mut brk = vec![0, frame_len as i32];
    if MAX_PRED_ORDER / 8 < frame_len {
        brk.push((MAX_PRED_ORDER / 8) as i32);
    }

    for ch in 1..=channels {
        for seg in [&fseg[ch], &pseg[ch]] {
            for &start in seg.start.iter().take(seg.nr + 1) {
                if start > 0 && start < frame_len as i32 {
                    brk.push(start);
                }
            }
        }
    }

    brk.sort_unstable();
    brk.dedup();
    brk
}

#[cfg(test)]
mod tests {
    use super::*;

    fn seg(starts: &[i32]) -> Seg {
        let mut seg = Seg {
            nr: starts.len().saturating_sub(1),
            ..Seg::default()
        };
        seg.start[..starts.len()].copy_from_slice(starts);
        seg
    }

    fn breakpoints(fseg_starts: &[i32], pseg_starts: &[i32], frame_len: usize) -> Vec<i32> {
        let mut fseg = [Seg::default(); MAX_CH + 1];
        let mut pseg = [Seg::default(); MAX_CH + 1];
        fseg[1] = seg(fseg_starts);
        pseg[1] = seg(pseg_starts);
        collect_breakpoints(&fseg, &pseg, 1, frame_len)
    }

    #[test]
    fn breakpoints_always_include_both_frame_ends() {
        assert_eq!(breakpoints(&[0, 4], &[0, 4], 4), vec![0, 4]);
    }

    #[test]
    fn breakpoints_are_sorted_and_deduplicated() {
        // The filter and table maps share a boundary, and the 16-byte rule
        // lands on top of one of them.
        let brk = breakpoints(&[0, 16, 32], &[0, 16, 32], 64);
        assert_eq!(brk, vec![0, 16, 32, 64]);

        let mut sorted = brk.clone();
        sorted.sort_unstable();
        assert_eq!(brk, sorted);
    }

    #[test]
    fn breakpoints_drop_ends_and_keep_the_prediction_prefix() {
        // 0 and frame_len are added by the collector, not by the maps.
        let brk = breakpoints(&[0, 8], &[0, 8], 8);
        assert_eq!(brk, vec![0, 8]);

        // A frame longer than MAX_PRED_ORDER / 8 gets that split point too.
        let brk = breakpoints(&[0, 4], &[0, 4], 32);
        assert_eq!(brk, vec![0, 4, 16, 32]);
    }

    #[test]
    fn an_empty_frame_has_no_breakpoints() {
        assert!(breakpoints(&[0, 0], &[0, 0], 0).is_empty());
    }
}
