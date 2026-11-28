//! Compares the GPU upscaler with reference frames.
//! Usage: compare MODEL.dat INPUT.rgb REFERENCE.rgb [FRAMES]
use std::time::Instant;

use nx2_ndve::gpu::{INPUT_BYTES, OUTPUT_BYTES};
use nx2_ndve::{Model, Upscaler};

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let model = Model::parse(&std::fs::read(&args[1]).unwrap()).unwrap();
    let input = std::fs::read(&args[2]).unwrap();
    let reference = std::fs::read(&args[3]).unwrap();
    let frames = (reference.len() / OUTPUT_BYTES)
        .min(args.get(4).map_or(usize::MAX, |s| s.parse().unwrap()));
    let t = Instant::now();
    let up = Upscaler::new(&model).unwrap();
    println!("{} ready in {:?}", up.adapter(), t.elapsed());
    let mut out = vec![0u8; OUTPUT_BYTES];
    let mut hist = [0u64; 256];
    for f in 0..frames {
        up.run(&input[f * INPUT_BYTES..(f + 1) * INPUT_BYTES], &mut out)
            .unwrap();
        let r = &reference[f * OUTPUT_BYTES..(f + 1) * OUTPUT_BYTES];
        let mut max = 0;
        let mut diff = 0;
        for (a, b) in out.iter().zip(r) {
            let d = a.abs_diff(*b);
            hist[d as usize] += 1;
            max = max.max(d);
            diff += (d > 0) as usize;
        }
        println!(
            "frame {f}: max |d| {max}, {diff} of {OUTPUT_BYTES} values differ ({:.4} %)",
            100.0 * diff as f64 / OUTPUT_BYTES as f64
        );
    }
    println!(
        "histogram: {:?}",
        hist.iter()
            .enumerate()
            .filter(|(_, n)| **n > 0)
            .collect::<Vec<_>>()
    );

    for _ in 0..2 {
        let prof = up.profile(&input[..INPUT_BYTES]).unwrap();
        let line: Vec<String> = prof
            .iter()
            .map(|(_, t)| format!("{:.1}", t * 1000.0))
            .collect();
        println!("per pass (ms): {}", line.join(" "));
    }
    // Throughput: keep both slots busy.
    let n = 120;
    let t = Instant::now();
    let mut pending = std::collections::VecDeque::new();
    for i in 0..n {
        let slot = i % Upscaler::SLOTS;
        if pending.len() == Upscaler::SLOTS {
            up.finish(pending.pop_front().unwrap(), &mut out).unwrap();
        }
        pending.push_back(
            up.submit(
                slot,
                &input[(i % frames.max(1)) * INPUT_BYTES..][..INPUT_BYTES],
            )
            .unwrap(),
        );
    }
    while let Some(p) = pending.pop_front() {
        up.finish(p, &mut out).unwrap();
    }
    let dt = t.elapsed().as_secs_f64();
    println!(
        "throughput: {:.1} ms/frame ({:.1} fps)",
        dt * 1000.0 / n as f64,
        n as f64 / dt
    );
}
