//! Scan a ROM for a byte pattern and print page:offset for every hit.
//! Usage: patternscan <rom> <hex-bytes-with-spaces> [max-hits]
fn main() {
    let a: Vec<String> = std::env::args().collect();
    let f = std::fs::read(&a[1]).unwrap();
    let pat: Vec<u8> = a[2]
        .split_whitespace()
        .map(|b| u8::from_str_radix(b, 16).expect("hex"))
        .collect();
    let max: usize = a.get(3).map_or(128, |s| s.parse().unwrap());
    let mut hits = 0;
    for (i, w) in f.windows(pat.len()).enumerate() {
        if w == &pat[..] {
            println!("page {:02X} offset {:04X} (window {:04X})", i / 0x4000, i % 0x4000, (i % 0x4000) + 0x4000);
            hits += 1;
            if hits >= max {
                break;
            }
        }
    }
    if hits == 0 {
        println!("no hits");
    }
}