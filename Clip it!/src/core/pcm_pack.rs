//! Fast lossless packing for the short PCM blocks held in the rolling audio buffer.
//! Each channel is predicted from its last few samples and only the small prediction
//! errors are stored (Rice coded). Unpacking returns exactly the samples that went in.

const BLOCK: usize = 256;
const MAX_ORDER: usize = 3;
/// Marks a block whose prediction errors are all zero, such as digital silence.
const ALL_ZERO: u32 = 31;

struct Writer {
    out: Vec<u8>,
    acc: u64,
    n: u32,
}

impl Writer {
    fn put(&mut self, value: u32, bits: u32) {
        self.acc = (self.acc << bits) | value as u64;
        self.n += bits;
        while self.n >= 8 {
            self.n -= 8;
            self.out.push((self.acc >> self.n) as u8);
        }
    }

    fn put_rice(&mut self, value: u32, k: u32) {
        let mut zeros = value >> k;
        while zeros >= 31 {
            self.put(0, 31);
            zeros -= 31;
        }
        self.put(1, zeros + 1);
        self.put(value & ((1 << k) - 1), k);
    }
}

struct Reader<'a> {
    data: &'a [u8],
    pos: usize,
    acc: u64,
    n: u32,
}

impl Reader<'_> {
    /// Leaves at least 56 bits available. Past the end it reads ones, so it always terminates.
    #[inline]
    fn refill(&mut self) {
        if let Some(word) = self.data.get(self.pos..self.pos + 8) {
            self.acc |= u64::from_be_bytes(word.try_into().unwrap()) >> self.n;
            let bytes = (63 - self.n) / 8;
            self.pos += bytes as usize;
            self.n += bytes * 8;
        } else {
            while self.n < 56 {
                let byte = self.data.get(self.pos).copied().unwrap_or(0xFF);
                self.acc |= (byte as u64) << (56 - self.n);
                self.pos += 1;
                self.n += 8;
            }
        }
    }

    #[inline(always)]
    fn skip(&mut self, bits: u32) {
        self.acc <<= bits;
        self.n -= bits;
    }

    #[inline(always)]
    fn get(&mut self, bits: u32) -> u32 {
        if bits == 0 {
            return 0;
        }
        if self.n < bits {
            self.refill();
        }
        let value = (self.acc >> (64 - bits)) as u32;
        self.skip(bits);
        value
    }

    #[inline(always)]
    fn get_rice(&mut self, k: u32) -> u32 {
        if self.n < 32 {
            self.refill();
        }
        let mut high = 0;
        loop {
            let zeros = self.acc.leading_zeros();
            if zeros < self.n {
                high += zeros;
                self.skip(zeros + 1);
                break;
            }
            high += self.n;
            self.skip(self.n);
            self.refill();
        }
        (high << k) | self.get(k)
    }
}

/// Prediction of the next sample from the previous three, newest first.
/// Real samples stay far inside `i32`; wrapping only matters for damaged data.
#[inline(always)]
fn predict(order: usize, last: [i32; MAX_ORDER]) -> i32 {
    match order {
        0 => 0,
        1 => last[0],
        2 => last[0].wrapping_mul(2).wrapping_sub(last[1]),
        _ => last[0]
            .wrapping_sub(last[1])
            .wrapping_mul(3)
            .wrapping_add(last[2]),
    }
}

/// The best predictor for a channel, and the total size of its errors.
fn best_order(samples: &[i32]) -> (usize, u64) {
    let mut sums = [0u64; MAX_ORDER + 1];
    let mut last = [0i32; MAX_ORDER];
    for (i, &x) in samples.iter().enumerate() {
        // Each predictor's error is the change in the previous predictor's error.
        let d1 = x - last[0];
        let d2 = d1 - last[1];
        let d3 = d2 - last[2];
        if i >= MAX_ORDER {
            sums[0] += x.unsigned_abs() as u64;
            sums[1] += d1.unsigned_abs() as u64;
            sums[2] += d2.unsigned_abs() as u64;
            sums[3] += d3.unsigned_abs() as u64;
        }
        last = [x, d1, d2];
    }
    let order = (0..sums.len()).min_by_key(|&o| sums[o]).unwrap();
    (order, sums[order])
}

fn write_channel(w: &mut Writer, samples: &[i32], order: usize) {
    w.put(order as u32, 2);
    let order = order.min(samples.len());
    let mut last = [0i32; MAX_ORDER];
    for &x in &samples[..order] {
        w.put(x as u32 & 0x1FFFF, 17);
        last = [x, last[0], last[1]];
    }
    let mut errors = [0u32; BLOCK];
    for block in samples[order..].chunks(BLOCK) {
        let mut sum = 0u64;
        for (e, &x) in errors.iter_mut().zip(block) {
            let d = x - predict(order, last);
            *e = ((d << 1) ^ (d >> 31)) as u32;
            sum += *e as u64;
            last = [x, last[0], last[1]];
        }
        if sum == 0 {
            w.put(ALL_ZERO, 5);
            continue;
        }
        let errors = &errors[..block.len()];
        let guess = (sum / block.len() as u64).max(1).ilog2();
        let size = |k: u32| {
            errors
                .iter()
                .map(|&e| (e >> k) as u64 + 1 + k as u64)
                .sum::<u64>()
        };
        let k = (guess.saturating_sub(1)..=guess + 1)
            .min_by_key(|&k| size(k))
            .unwrap();
        w.put(k, 5);
        for &e in errors {
            w.put_rice(e, k);
        }
    }
}

fn read_channel(r: &mut Reader, frames: usize, emit: impl FnMut(usize, i32)) {
    // One tight loop per predictor keeps saving long clips quick.
    match r.get(2) {
        0 => read_samples::<0>(r, frames, emit),
        1 => read_samples::<1>(r, frames, emit),
        2 => read_samples::<2>(r, frames, emit),
        _ => read_samples::<3>(r, frames, emit),
    }
}

fn read_samples<const ORDER: usize>(
    r: &mut Reader,
    frames: usize,
    mut emit: impl FnMut(usize, i32),
) {
    let start = ORDER.min(frames);
    let mut last = [0i32; MAX_ORDER];
    for i in 0..start {
        let x = ((r.get(17) << 15) as i32) >> 15;
        emit(i, x);
        last = [x, last[0], last[1]];
    }
    let mut i = start;
    while i < frames {
        let end = (i + BLOCK).min(frames);
        let k = r.get(5);
        while i < end {
            let e = if k == ALL_ZERO { 0 } else { r.get_rice(k) };
            let x = predict(ORDER, last).wrapping_add((e >> 1) as i32 ^ -((e & 1) as i32));
            emit(i, x);
            last = [x, last[0], last[1]];
            i += 1;
        }
    }
}

/// Pack interleaved mono or stereo samples. `None` when packing would not make them smaller.
pub(super) fn pack(pcm: &[i16], channels: usize) -> Option<Vec<u8>> {
    let mut w = Writer {
        out: Vec::with_capacity(pcm.len()),
        acc: 0,
        n: 0,
    };
    let mut a: Vec<i32> = pcm.iter().step_by(channels).map(|&s| s as i32).collect();
    if channels == 1 {
        let (order, _) = best_order(&a);
        write_channel(&mut w, &a, order);
    } else {
        let mut b: Vec<i32> = pcm.iter().skip(1).step_by(2).map(|&s| s as i32).collect();
        let (mut order_a, sum_a) = best_order(&a);
        let (mut order_b, sum_b) = best_order(&b);
        // Left and right are usually similar, so their average and difference are often smaller.
        let mid: Vec<i32> = a.iter().zip(&b).map(|(l, r)| (l + r) >> 1).collect();
        let side: Vec<i32> = a.iter().zip(&b).map(|(l, r)| l - r).collect();
        let (order_m, sum_m) = best_order(&mid);
        let (order_s, sum_s) = best_order(&side);
        let joined = sum_m + sum_s < sum_a + sum_b;
        if joined {
            (a, b, order_a, order_b) = (mid, side, order_m, order_s);
        }
        w.put(joined as u32, 1);
        write_channel(&mut w, &a, order_a);
        write_channel(&mut w, &b, order_b);
    }
    w.put(0, 7);
    (w.out.len() < pcm.len() * 2).then_some(w.out)
}

/// Exact inverse of [`pack`]. `out` is overwritten; `scratch` only avoids repeated allocations.
pub(super) fn unpack(
    data: &[u8],
    frames: usize,
    channels: usize,
    out: &mut Vec<i16>,
    scratch: &mut Vec<i32>,
) {
    out.clear();
    out.resize(frames * channels, 0);
    let mut r = Reader {
        data,
        pos: 0,
        acc: 0,
        n: 0,
    };
    if channels == 1 {
        read_channel(&mut r, frames, |i, x| out[i] = x as i16);
        return;
    }
    let joined = r.get(1) == 1;
    scratch.clear();
    scratch.resize(frames, 0);
    read_channel(&mut r, frames, |i, x| scratch[i] = x);
    read_channel(&mut r, frames, |i, x| {
        let (l, r) = if joined {
            let sum = scratch[i].wrapping_mul(2) | (x & 1);
            (sum.wrapping_add(x) >> 1, sum.wrapping_sub(x) >> 1)
        } else {
            (scratch[i], x)
        };
        out[2 * i] = l as i16;
        out[2 * i + 1] = r as i16;
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Rng(u32);
    impl Rng {
        fn next(&mut self) -> u32 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 17;
            self.0 ^= self.0 << 5;
            self.0
        }
    }

    /// Returns the packed size, or `None` if the block is kept as plain samples.
    fn check(pcm: &[i16], channels: usize) -> Option<usize> {
        let packed = pack(pcm, channels)?;
        assert!(packed.len() < pcm.len() * 2);
        let (mut out, mut scratch) = (vec![7; 5], vec![9; 5]);
        unpack(
            &packed,
            pcm.len() / channels,
            channels,
            &mut out,
            &mut scratch,
        );
        assert!(out == pcm, "{channels} channels, {} samples", pcm.len());
        Some(packed.len())
    }

    #[test]
    fn every_kind_of_sound_comes_back_exactly() {
        let mut rng = Rng(1);
        for channels in [1, 2] {
            for frames in [1, 2, 3, 4, 5, 255, 256, 257, 258, 259, 260, 480, 2400, 4801] {
                let n = frames * channels;
                check(&vec![0; n], channels);
                check(&vec![i16::MIN; n], channels);
                check(&vec![i16::MAX; n], channels);
                // Largest possible jumps, opposite in each ear.
                check(
                    &(0..n)
                        .map(|i| if i % 2 == 0 { i16::MIN } else { i16::MAX })
                        .collect::<Vec<_>>(),
                    channels,
                );
                check(
                    &(0..n)
                        .map(|i| {
                            if (i / channels + i % channels) % 2 == 0 {
                                i16::MIN
                            } else {
                                i16::MAX
                            }
                        })
                        .collect::<Vec<_>>(),
                    channels,
                );
                // One loud click in silence, at every kind of position.
                for at in [0, n / 3, n - 1] {
                    let mut click = vec![0; n];
                    click[at] = i16::MIN;
                    check(&click, channels);
                }
                for bits in 1..=16 {
                    let noise: Vec<i16> = (0..n)
                        .map(|_| ((rng.next() as i32) >> (32 - bits)) as i16)
                        .collect();
                    check(&noise, channels);
                }
                for amp in [3.0, 900.0, 32767.0] {
                    let tone: Vec<i16> = (0..n)
                        .map(|i| {
                            (((i / channels) as f32 * 0.03 + (i % channels) as f32).sin() * amp)
                                as i16
                        })
                        .collect();
                    check(&tone, channels);
                }
            }
        }
    }

    #[test]
    fn random_mixtures_come_back_exactly() {
        let mut rng = Rng(99);
        for round in 0..3000 {
            let channels = 1 + round % 2;
            let frames = 1 + rng.next() as usize % 700;
            let mut level = 0i32;
            let pcm: Vec<i16> = (0..frames * channels)
                .map(|_| {
                    // Changes character inside a block: silence, drift, noise and clipping.
                    match rng.next() % 40 {
                        0 => level = 0,
                        1 => level = i16::MAX as i32,
                        2 => level = i16::MIN as i32,
                        _ => level += (rng.next() as i32) >> (16 + round % 16),
                    }
                    level = level.clamp(-32768, 32767);
                    level as i16
                })
                .collect();
            check(&pcm, channels);
        }
    }

    #[test]
    fn silence_and_doubled_mics_shrink_and_noise_never_grows() {
        let mut rng = Rng(5);
        assert!(check(&[0; 4800], 2).unwrap() < 32);
        let voice: Vec<i16> = (0..2400)
            .map(|i| ((i as f32 * 0.02).sin() * 4000.0) as i16 + (rng.next() % 64) as i16)
            .collect();
        let doubled: Vec<i16> = voice.iter().flat_map(|&s| [s, s]).collect();
        let (one, two) = (check(&voice, 1).unwrap(), check(&doubled, 2).unwrap());
        assert!(one < 2400 * 2 * 6 / 10, "{one}");
        assert!(
            two < one + 32,
            "the second copy of the same mic should cost almost nothing"
        );
        let noise: Vec<i16> = (0..4800).map(|_| rng.next() as i16).collect();
        assert!(pack(&noise, 2).is_none());
    }

    #[test]
    fn damaged_data_cannot_hang_or_crash() {
        let mut rng = Rng(3);
        let (mut out, mut scratch) = (Vec::new(), Vec::new());
        for len in 0..200 {
            let junk: Vec<u8> = (0..len).map(|_| rng.next() as u8).collect();
            unpack(&junk, 2400, 1 + len % 2, &mut out, &mut scratch);
            unpack(&vec![0; len], 2400, 1 + len % 2, &mut out, &mut scratch);
        }
    }

    #[test]
    #[ignore = "timing"]
    fn bench_pack() {
        let mut rng = Rng(8);
        for amp in [30.0f32, 3000.0] {
            let pcm: Vec<i16> = (0..4800)
                .map(|i| {
                    (((i / 2) as f32 * 0.05).sin() * amp * 4.0
                        + (rng.next() % 1000) as f32 * amp / 1000.0) as i16
                })
                .collect();
            let t = std::time::Instant::now();
            for _ in 0..1200 {
                std::hint::black_box(pack(&pcm, 2));
            }
            let (packing, packed) = (t.elapsed(), pack(&pcm, 2).unwrap());
            let (mut out, mut scratch, t) = (Vec::new(), Vec::new(), std::time::Instant::now());
            for _ in 0..1200 {
                unpack(
                    std::hint::black_box(&packed),
                    2400,
                    2,
                    &mut out,
                    &mut scratch,
                );
            }
            println!(
                "one minute of stereo: pack {packing:?}, unpack {:?}, {}% of the size",
                t.elapsed(),
                packed.len() * 100 / 9600
            );
        }
    }
}
