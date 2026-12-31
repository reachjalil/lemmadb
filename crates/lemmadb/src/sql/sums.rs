//! The sums of bytes that SQL can ask for: md5, as RFC 1321 describes it, SHA-2, as FIPS 180-4 does, and the hash behind
//! `hashtext`.

use std::array;

/// The fractions of the square roots of the first 16 primes, in 64 bits
#[rustfmt::skip]
const SQUARES: [u64; 16] = [
    0x6a09e667f3bcc908, 0xbb67ae8584caa73b, 0x3c6ef372fe94f82b, 0xa54ff53a5f1d36f1, 0x510e527fade682d1,
    0x9b05688c2b3e6c1f, 0x1f83d9abfb41bd6b, 0x5be0cd19137e2179, 0xcbbb9d5dc1059ed8, 0x629a292a367cd507,
    0x9159015a3070dd17, 0x152fecd8f70e5939, 0x67332667ffc00b31, 0x8eb44a8768581511, 0xdb0c2e0d64f98fa7,
    0x47b5481dbefa4fa4,
];

/// The same of the cube roots of the first 80 primes
#[rustfmt::skip]
const CUBES: [u64; 80] = [
    0x428a2f98d728ae22, 0x7137449123ef65cd, 0xb5c0fbcfec4d3b2f, 0xe9b5dba58189dbbc, 0x3956c25bf348b538,
    0x59f111f1b605d019, 0x923f82a4af194f9b, 0xab1c5ed5da6d8118, 0xd807aa98a3030242, 0x12835b0145706fbe,
    0x243185be4ee4b28c, 0x550c7dc3d5ffb4e2, 0x72be5d74f27b896f, 0x80deb1fe3b1696b1, 0x9bdc06a725c71235,
    0xc19bf174cf692694, 0xe49b69c19ef14ad2, 0xefbe4786384f25e3, 0x0fc19dc68b8cd5b5, 0x240ca1cc77ac9c65,
    0x2de92c6f592b0275, 0x4a7484aa6ea6e483, 0x5cb0a9dcbd41fbd4, 0x76f988da831153b5, 0x983e5152ee66dfab,
    0xa831c66d2db43210, 0xb00327c898fb213f, 0xbf597fc7beef0ee4, 0xc6e00bf33da88fc2, 0xd5a79147930aa725,
    0x06ca6351e003826f, 0x142929670a0e6e70, 0x27b70a8546d22ffc, 0x2e1b21385c26c926, 0x4d2c6dfc5ac42aed,
    0x53380d139d95b3df, 0x650a73548baf63de, 0x766a0abb3c77b2a8, 0x81c2c92e47edaee6, 0x92722c851482353b,
    0xa2bfe8a14cf10364, 0xa81a664bbc423001, 0xc24b8b70d0f89791, 0xc76c51a30654be30, 0xd192e819d6ef5218,
    0xd69906245565a910, 0xf40e35855771202a, 0x106aa07032bbd1b8, 0x19a4c116b8d2d0c8, 0x1e376c085141ab53,
    0x2748774cdf8eeb99, 0x34b0bcb5e19b48a8, 0x391c0cb3c5c95a63, 0x4ed8aa4ae3418acb, 0x5b9cca4f7763e373,
    0x682e6ff3d6b2b8a3, 0x748f82ee5defb2fc, 0x78a5636f43172f60, 0x84c87814a1f0ab72, 0x8cc702081a6439ec,
    0x90befffa23631e28, 0xa4506cebde82bde9, 0xbef9a3f7b2c67915, 0xc67178f2e372532b, 0xca273eceea26619c,
    0xd186b8c721c0c207, 0xeada7dd6cde0eb1e, 0xf57d4f7fee6ed178, 0x06f067aa72176fba, 0x0a637dc5a2c898a6,
    0x113f9804bef90dae, 0x1b710b35131c471b, 0x28db77f523047d84, 0x32caab7b40c72493, 0x3c9ebe0a15c9bebc,
    0x431d67c49c100d4c, 0x4cc5d4becb3e42b6, 0x597f299cfc657e2a, 0x5fcb6fab3ad6faec, 0x6c44198c4a475817,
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
/// words of 32 bits, so they take the first half of a number in the tables. Only SHA-224 begins with second halves.
pub fn sha(bits: usize, bytes: &[u8]) -> Vec<u8> {
    let is_long = bits > 256;
    let (size, rounds, turns) = match is_long {
        true => (8, 80, [[28, 34, 39], [14, 18, 41], [1, 8, 7], [19, 61, 6]]),
        false => (4, 64, [[2, 13, 22], [6, 11, 25], [7, 18, 3], [17, 19, 10]]),
    };
    let number = |number: u64| if is_long { number } else { number >> 32 };
    let turn = |word: u64, by| if is_long { word.rotate_right(by) } else { (word as u32).rotate_right(by).into() };
    let mix = |word, [one, two, three]: [u32; 3]| turn(word, one) ^ turn(word, two) ^ turn(word, three);
    let shift = |word, [one, two, three]: [u32; 3]| turn(word, one) ^ turn(word, two) ^ word >> three;
    let sum = |parts: &[u64]| {
        let all = parts.iter().fold(0_u64, |all, part| all.wrapping_add(*part));
        if is_long { all } else { all & 0xffff_ffff }
    };
    let mut state: [u64; 8] = array::from_fn(|at| match bits {
        224 => SQUARES[at + 8] & 0xffff_ffff,
        384 => SQUARES[at + 8],
        _ => number(SQUARES[at]),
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
            let one = sum(&[h, mix(e, turns[1]), e & f ^ !e & g, number(CUBES[at]), words[at]]);
            let two = sum(&[mix(a, turns[0]), a & b ^ a & c ^ b & c]);
            now = [sum(&[one, two]), a, b, c, sum(&[d, one]), e, f, g];
        }
        state = array::from_fn(|at| sum(&[state[at], now[at]]));
    }
    state.iter().flat_map(|word| word.to_be_bytes().into_iter().skip(8 - size)).take(bits / 8).collect()
}

/// The hash that PostgreSQL has for a text, which is the public one called lookup3. Programs make the number of a lock
/// from a name with it.
pub fn hash(bytes: &[u8]) -> i32 {
    seeded_hash(bytes, 0) as i32
}

/// The extended lookup3 hash used by PostgreSQL's hash operator classes.
pub(super) fn seeded_hash(bytes: &[u8], seed: u64) -> u64 {
    fn mix(state: &mut [u32; 3]) {
        for (at, turns) in [(0, 4), (1, 6), (2, 8), (0, 16), (1, 19), (2, 4)] {
            let (next, last) = ((at + 1) % 3, (at + 2) % 3);
            state[at] = state[at].wrapping_sub(state[last]) ^ state[last].rotate_left(turns);
            state[last] = state[last].wrapping_add(state[next]);
        }
    }
    let mut state = [0x9e3779b9_u32.wrapping_add(bytes.len() as u32).wrapping_add(3_923_095); 3];
    if seed != 0 {
        state[0] = state[0].wrapping_add((seed >> 32) as u32);
        state[1] = state[1].wrapping_add(seed as u32);
        mix(&mut state);
    }
    let (blocks, rest) = bytes.as_chunks::<12>();
    for block in blocks {
        for (at, byte) in block.iter().enumerate() {
            state[at / 4] = state[at / 4].wrapping_add(u32::from(*byte) << (8 * (at % 4)));
        }
        mix(&mut state);
    }
    for (at, byte) in rest.iter().enumerate() {
        // The first byte of the last word stays free.
        state[at / 4] = state[at / 4].wrapping_add(u32::from(*byte) << (8 * (at % 4 + at / 8)));
    }
    for (at, turns) in [(2, 14), (0, 11), (1, 25), (2, 16), (0, 4), (1, 14), (2, 24)] {
        let last = (at + 2) % 3;
        state[at] = (state[at] ^ state[last]).wrapping_sub(state[last].rotate_left(turns));
    }
    (u64::from(state[1]) << 32) | u64::from(state[2])
}
