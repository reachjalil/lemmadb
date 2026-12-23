//! The sums of bytes that SQL can ask for: md5, as RFC 1321 describes it, and SHA-2, as FIPS 180-4 does.

use std::array;

/// The fractions of the square roots of the first 16 primes, each as 64 bits in two halves
const SQUARES: [u32; 32] = [
    0x6a09e667, 0xf3bcc908, 0xbb67ae85, 0x84caa73b, 0x3c6ef372, 0xfe94f82b, 0xa54ff53a, 0x5f1d36f1, 0x510e527f,
    0xade682d1, 0x9b05688c, 0x2b3e6c1f, 0x1f83d9ab, 0xfb41bd6b, 0x5be0cd19, 0x137e2179, 0xcbbb9d5d, 0xc1059ed8,
    0x629a292a, 0x367cd507, 0x9159015a, 0x3070dd17, 0x152fecd8, 0xf70e5939, 0x67332667, 0xffc00b31, 0x8eb44a87,
    0x68581511, 0xdb0c2e0d, 0x64f98fa7, 0x47b5481d, 0xbefa4fa4,
];

/// The same of the cube roots of the first 80 primes
const CUBES: [u32; 160] = [
    0x428a2f98, 0xd728ae22, 0x71374491, 0x23ef65cd, 0xb5c0fbcf, 0xec4d3b2f, 0xe9b5dba5, 0x8189dbbc, 0x3956c25b,
    0xf348b538, 0x59f111f1, 0xb605d019, 0x923f82a4, 0xaf194f9b, 0xab1c5ed5, 0xda6d8118, 0xd807aa98, 0xa3030242,
    0x12835b01, 0x45706fbe, 0x243185be, 0x4ee4b28c, 0x550c7dc3, 0xd5ffb4e2, 0x72be5d74, 0xf27b896f, 0x80deb1fe,
    0x3b1696b1, 0x9bdc06a7, 0x25c71235, 0xc19bf174, 0xcf692694, 0xe49b69c1, 0x9ef14ad2, 0xefbe4786, 0x384f25e3,
    0x0fc19dc6, 0x8b8cd5b5, 0x240ca1cc, 0x77ac9c65, 0x2de92c6f, 0x592b0275, 0x4a7484aa, 0x6ea6e483, 0x5cb0a9dc,
    0xbd41fbd4, 0x76f988da, 0x831153b5, 0x983e5152, 0xee66dfab, 0xa831c66d, 0x2db43210, 0xb00327c8, 0x98fb213f,
    0xbf597fc7, 0xbeef0ee4, 0xc6e00bf3, 0x3da88fc2, 0xd5a79147, 0x930aa725, 0x06ca6351, 0xe003826f, 0x14292967,
    0x0a0e6e70, 0x27b70a85, 0x46d22ffc, 0x2e1b2138, 0x5c26c926, 0x4d2c6dfc, 0x5ac42aed, 0x53380d13, 0x9d95b3df,
    0x650a7354, 0x8baf63de, 0x766a0abb, 0x3c77b2a8, 0x81c2c92e, 0x47edaee6, 0x92722c85, 0x1482353b, 0xa2bfe8a1,
    0x4cf10364, 0xa81a664b, 0xbc423001, 0xc24b8b70, 0xd0f89791, 0xc76c51a3, 0x0654be30, 0xd192e819, 0xd6ef5218,
    0xd6990624, 0x5565a910, 0xf40e3585, 0x5771202a, 0x106aa070, 0x32bbd1b8, 0x19a4c116, 0xb8d2d0c8, 0x1e376c08,
    0x5141ab53, 0x2748774c, 0xdf8eeb99, 0x34b0bcb5, 0xe19b48a8, 0x391c0cb3, 0xc5c95a63, 0x4ed8aa4a, 0xe3418acb,
    0x5b9cca4f, 0x7763e373, 0x682e6ff3, 0xd6b2b8a3, 0x748f82ee, 0x5defb2fc, 0x78a5636f, 0x43172f60, 0x84c87814,
    0xa1f0ab72, 0x8cc70208, 0x1a6439ec, 0x90befffa, 0x23631e28, 0xa4506ceb, 0xde82bde9, 0xbef9a3f7, 0xb2c67915,
    0xc67178f2, 0xe372532b, 0xca273ece, 0xea26619c, 0xd186b8c7, 0x21c0c207, 0xeada7dd6, 0xcde0eb1e, 0xf57d4f7f,
    0xee6ed178, 0x06f067aa, 0x72176fba, 0x0a637dc5, 0xa2c898a6, 0x113f9804, 0xbef90dae, 0x1b710b35, 0x131c471b,
    0x28db77f5, 0x23047d84, 0x32caab7b, 0x40c72493, 0x3c9ebe0a, 0x15c9bebc, 0x431d67c4, 0x9c100d4c, 0x4cc5d4be,
    0xcb3e42b6, 0x597f299c, 0xfc657e2a, 0x5fcb6fab, 0x3ad6faec, 0x6c44198c, 0x4a475817,
];

/// The bytes, a bit that is set, zeros, and how many bits the bytes have. Together they are blocks of this size.
fn padded(bytes: &[u8], size: usize, count: &[u8]) -> Vec<u8> {
    let used = bytes.len() + 1 + count.len();
    [bytes, &[0x80], &vec![0; used.next_multiple_of(size) - used], count].concat()
}

pub fn md5(bytes: &[u8]) -> Vec<u8> {
    const TURNS: [[u32; 4]; 4] = [[7, 12, 17, 22], [5, 9, 14, 20], [4, 11, 16, 23], [6, 10, 15, 21]];
    let sines: Vec<u32> = (1..=64).map(|at| (f64::from(at).sin().abs() * 4_294_967_296.0) as u32).collect();
    let mut state = [0x67452301_u32, 0xefcdab89, 0x98badcfe, 0x10325476];
    for block in padded(bytes, 64, &(bytes.len() as u64 * 8).to_le_bytes()).chunks(64) {
        let [mut a, mut b, mut c, mut d] = state;
        for at in 0..64 {
            let (mixed, place) = match at / 16 {
                0 => (b & c | !b & d, at),
                1 => (b & d | c & !d, 5 * at + 1),
                2 => (b ^ c ^ d, 3 * at + 5),
                _ => (c ^ (b | !d), 7 * at),
            };
            let word = block[place % 16 * 4..][..4].iter().rev().fold(0, |all, byte| all << 8 | u32::from(*byte));
            let sum = a.wrapping_add(mixed).wrapping_add(sines[at]).wrapping_add(word);
            (a, d, c, b) = (d, c, b, b.wrapping_add(sum.rotate_left(TURNS[at / 16][at % 4])));
        }
        let new = [a, b, c, d];
        state = array::from_fn(|at| state[at].wrapping_add(new[at]));
    }
    state.iter().flat_map(|word| word.to_le_bytes()).collect()
}

/// SHA-224, SHA-256, SHA-384 or SHA-512, by how many bits the sum has. The first two do the same as the others with
/// words of 32 bits, so they take one half of a number in the tables: the first, or the second to begin SHA-224.
pub fn sha(bits: usize, bytes: &[u8]) -> Vec<u8> {
    let is_long = bits > 256;
    let (size, rounds, turns) = match is_long {
        true => (8, 80, [[28, 34, 39], [14, 18, 41], [1, 8, 7], [19, 61, 6]]),
        false => (4, 64, [[2, 13, 22], [6, 11, 25], [7, 18, 3], [17, 19, 10]]),
    };
    let number = |table: &[u32], at: usize| match is_long {
        true => u64::from(table[2 * at]) << 32 | u64::from(table[2 * at + 1]),
        false => table[2 * at].into(),
    };
    let turn = |word: u64, by| if is_long { word.rotate_right(by) } else { (word as u32).rotate_right(by).into() };
    let mix = |word, [one, two, three]: [u32; 3]| turn(word, one) ^ turn(word, two) ^ turn(word, three);
    let shift = |word, [one, two, three]: [u32; 3]| turn(word, one) ^ turn(word, two) ^ word >> three;
    let sum = |parts: &[u64]| {
        let all = parts.iter().fold(0_u64, |all, part| all.wrapping_add(*part));
        if is_long { all } else { all & 0xffff_ffff }
    };
    let mut state: [u64; 8] = array::from_fn(|at| match bits {
        224 => SQUARES[2 * at + 17].into(),
        384 => number(&SQUARES, at + 8),
        _ => number(&SQUARES, at),
    });
    let count = (bytes.len() as u128 * 8).to_be_bytes();
    for block in padded(bytes, 16 * size, &count[16 - 2 * size..]).chunks(16 * size) {
        let word = |bytes: &[u8]| bytes.iter().fold(0, |all, byte| all << 8 | u64::from(*byte));
        let mut words: Vec<u64> = block.chunks(size).map(word).collect();
        let mut now = state;
        for at in 0..rounds {
            if at >= 16 {
                let (near, far) = (shift(words[at - 2], turns[3]), shift(words[at - 15], turns[2]));
                words.push(sum(&[near, words[at - 7], far, words[at - 16]]));
            }
            let [a, b, c, d, e, f, g, h] = now;
            let one = sum(&[h, mix(e, turns[1]), e & f ^ !e & g, number(&CUBES, at), words[at]]);
            let two = sum(&[mix(a, turns[0]), a & b ^ a & c ^ b & c]);
            now = [sum(&[one, two]), a, b, c, sum(&[d, one]), e, f, g];
        }
        state = array::from_fn(|at| sum(&[state[at], now[at]]));
    }
    state.iter().flat_map(|word| word.to_be_bytes().into_iter().skip(8 - size)).take(bits / 8).collect()
}
