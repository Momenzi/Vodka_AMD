//! Synthetic XMA2 streams. Keep the wire encoding independent of the VLC reader.
use super::*;

fn frame(d: &Decoder, shift: usize, mode: usize) -> (Vec<u8>, usize) {
    let mut data = vec![0u8; 2048];
    let mut bits = LENGTH_BITS as usize;
    let mut put = |value: usize, width: u32| {
        for i in (0..width).rev() {
            data[bits / 8] |= (((value >> i) & 1) as u8) << (7 - bits % 8);
            bits += 1;
        }
    };
    put(1, 1); // Fixed tiling. The final 128-sample tile is implicit.
    for _ in 0..[1, 2, 3][shift] {
        put([0, 2, 3][shift], if shift == 0 { 1 } else { 2 });
    }
    put(0, 9 + (d.channels == 2) as u32); // No post-processing, gain or trim.
    let n = FRAME_SAMPLES >> shift;
    for tile in 0..1 << shift {
        put(0, 2); // No fill, reserved bit clear.
        if d.channels == 2 {
            match mode {
                0 => put(0b001, 3), // Mid/side across all bands.
                1 => {
                    put(0, 3);
                    for band in 0..d.num_sfb[shift] {
                        put(band & 1, 1);
                    }
                }
                _ => put(0b010, 3), // Independent channels.
            }
        }
        put(if mode == 3 { 2 } else { 3 }, d.channels as u32);
        put(1, 1); // Explicit vector count.
        let vectors = [0, n / 8, n / 4, n / 16][mode];
        for _ in 0..d.channels {
            put(vectors, log2(n / 4) + 1);
        }
        put((mode + tile) * 3, 6);
        if d.channels == 2 {
            put(0, 5); // No quant step modifiers.
        }
        for c in 0..d.channels {
            if tile == 0 {
                put(c, 2);
                for band in 0..d.num_sfb[shift] {
                    match band % 4 {
                        0 => put(0b001, 3), // +1
                        2 => put(0b01, 2),  // -1
                        _ => put(1, 1),     // 0
                    }
                }
            } else {
                put(0, 1); // Reuse scale factors.
            }
        }
        for c in 0..d.channels {
            if c == 1 && mode == 3 {
                continue;
            }
            put(c, 1); // Use both run-level tables.
            for j in 0..vectors {
                let signs = j * 13 + c * 3 + tile;
                if j % 3 == 0 {
                    put(0b100000, 6); // (1,1,1,1)
                    put(signs, 4);
                } else {
                    put(0b110101, 6); // (1,0,0,1)
                    put(signs, 2);
                }
            }
            if vectors * 4 < n {
                for j in 0..n / 16 {
                    put((j + tile + c) & 1, 3); // Run 0, level 1, sign.
                }
                put([0b0101011, 0b1111111][c], 7); // End of block.
            }
        }
    }
    put(0, 2);
    data[..2].copy_from_slice(&(((bits as u16) << 1) | 1).to_be_bytes());
    data.truncate(bits.div_ceil(8));
    (data, bits)
}

#[test]
fn mixed_tiles_match_original_pcm_through_flush() {
    // Digests from the previous decoder. Keep overlap live across tile changes.
    for channels in 1..=2 {
        let mut pcm = Vec::new();
        for rate in [24_000, 32_000, 44_100, 48_000] {
            let mut d = Decoder::new(channels, rate);
            for mode in 0..(2 + channels) {
                for shift in [0, 1, 2, 0, 2, 1] {
                    let (data, bits) = frame(&d, shift, mode);
                    d.decode(&data, bits, &mut pcm).unwrap();
                }
            }
            d.flush(&mut pcm);
        }
        let hash = pcm
            .iter()
            .flat_map(|s| s.to_le_bytes())
            .fold(0xcbf29ce484222325u64, |h, b| {
                (h ^ u64::from(b)).wrapping_mul(0x100000001b3)
            });
        assert_eq!(hash, [0xc61d1ef5f245dd78, 0x6f89096c4637c855][channels - 1]);
    }
}

#[test]
#[ignore = "manual release timing"]
fn time_subframes() {
    use std::{hint::black_box, time::Instant};
    let mut workloads = Vec::new();
    for channels in 1..=2 {
        for mode in 0..(2 + channels) {
            let d = Decoder::new(channels, 48_000);
            let frames = [0, 1, 2].map(|shift| {
                let (data, bits) = frame(&d, shift, mode);
                let header = LENGTH_BITS + 1 + [1, 4, 6][shift] + 9 + (channels == 2) as u32;
                (data, bits, header)
            });
            workloads.push((d, frames));
        }
    }
    for rounds in [100, 1000] {
        let start = Instant::now();
        for _ in 0..rounds {
            for (d, frames) in &mut workloads {
                for (shift, (data, bits, header)) in frames.iter().enumerate() {
                    let mut b = Bits::new(black_box(data), *bits);
                    b.read(*header);
                    d.parsed_all_subframes = false;
                    for ch in &mut d.ch[..d.channels] {
                        ch.decoded_samples = 0;
                        ch.cur_subframe = 0;
                        ch.reuse_sf = false;
                        ch.num_subframes = 1 << shift;
                        ch.subframe_len[..ch.num_subframes].fill(FRAME_SAMPLES >> shift);
                    }
                    while !d.parsed_all_subframes {
                        d.subframe(&mut b).unwrap();
                    }
                    for ch in &mut d.ch[..d.channels] {
                        black_box(&ch.out);
                        ch.out.copy_within(FRAME_SAMPLES.., 0);
                    }
                }
            }
        }
        if rounds == 1000 {
            println!(
                "elapsed_ns={} subframes={}",
                start.elapsed().as_nanos(),
                rounds * workloads.len() * 7
            );
        }
    }
}

#[test]
fn escaped_pairs_and_zero_vector_switch_to_runs() {
    // Table 0, vec4 escape, two (1,1) pairs, signs 1010, all-zero
    // vector, run 0 level +1, then end of block. No explicit count.
    let data = (0b00111011101010110010010101011u32 << 3).to_be_bytes();
    let mut b = Bits::new(&data, 29);
    let mut d = Decoder::new(1, 48_000);
    d.ch[0].num_vec_coeffs = FRAME_SAMPLES;
    d.coefficients(&mut b, 0).unwrap();
    assert_eq!(b.consumed(), 29);
    assert_eq!(
        &d.ch[0].coeffs[..9],
        &[1.0, -1.0, 1.0, -1.0, 0.0, 0.0, 0.0, 0.0, 1.0]
    );
    assert!(d.ch[0].coeffs[9..].iter().all(|&v| v == 0.0));
}
