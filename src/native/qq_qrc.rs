//! QQ 音乐本地 QRC 歌词解密与解析。
//!
//! QQ 音乐桌面端会把当前歌曲的富文本歌词缓存为 `QQMusicLyricNew/<歌手> - <歌名> - <秒> - <专辑>_qm.qrc`。
//! 这份缓存与客户端歌词面板使用完全相同的版本与时间轴（包括 Live、现场版、新发行专辑等在线搜索
//! 接口可能尚未收录或容易匹配错的曲目），因此优先读取本地 QRC 可以彻底避免「歌词是另一版本」的
//! 不同步问题。
//!
//! 本地 QRC 文件不是标准 DES：数据先经过 QMC1 固定密钥表异或，随后去掉 `[offset:0]\n` 前缀，
//! 剩余每 8 字节用 QQ 自定义的 Triple-DES 变体解密，最后 zlib 解压得到 XML。本模块按公开逆向
//! 算法（WXRIW/QQMusicDecoder、LDDC、QQMusicApi）实现只读解密，不修改缓存文件。

use std::io::Read;

use flate2::read::ZlibDecoder;

use super::lyrics::{LyricLine, Lyrics};

/// 本地 QRC 文件 QMC1 异或表（参考 `jixunmoe/qmc-decode`）。
const QMC1_KEY: [u8; 128] = [
    0xc3, 0x4a, 0xd6, 0xca, 0x90, 0x67, 0xf7, 0x52, 0xd8, 0xa1, 0x66, 0x62, 0x9f, 0x5b, 0x09, 0x00,
    0xc3, 0x5e, 0x95, 0x23, 0x9f, 0x13, 0x11, 0x7e, 0xd8, 0x92, 0x3f, 0xbc, 0x90, 0xbb, 0x74, 0x0e,
    0xc3, 0x47, 0x74, 0x3d, 0x90, 0xaa, 0x3f, 0x51, 0xd8, 0xf4, 0x11, 0x84, 0x9f, 0xde, 0x95, 0x1d,
    0xc3, 0xc6, 0x09, 0xd5, 0x9f, 0xfa, 0x66, 0xf9, 0xd8, 0xf0, 0xf7, 0xa0, 0x90, 0xa1, 0xd6, 0xf3,
    0xc3, 0xf3, 0xd6, 0xa1, 0x90, 0xa0, 0xf7, 0xf0, 0xd8, 0xf9, 0x66, 0xfa, 0x9f, 0xd5, 0x09, 0xc6,
    0xc3, 0x1d, 0x95, 0xde, 0x9f, 0x84, 0x11, 0xf4, 0xd8, 0x51, 0x3f, 0xaa, 0x90, 0x3d, 0x74, 0x47,
    0xc3, 0x0e, 0x74, 0xbb, 0x90, 0xbc, 0x3f, 0x92, 0xd8, 0x7e, 0x11, 0x13, 0x9f, 0x23, 0x95, 0x5e,
    0xc3, 0x00, 0x09, 0x5b, 0x9f, 0x62, 0x66, 0xa1, 0xd8, 0x52, 0xf7, 0x67, 0x90, 0xca, 0xd6, 0x4a,
];

const QRC_KEY: &[u8; 24] = b"!@#)(*$%123ZXC!@!@#)(NHL";

const SBOX: [[u8; 64]; 8] = [
    [
        14, 4, 13, 1, 2, 15, 11, 8, 3, 10, 6, 12, 5, 9, 0, 7, 0, 15, 7, 4, 14, 2, 13, 1, 10, 6, 12,
        11, 9, 5, 3, 8, 4, 1, 14, 8, 13, 6, 2, 11, 15, 12, 9, 7, 3, 10, 5, 0, 15, 12, 8, 2, 4, 9,
        1, 7, 5, 11, 3, 14, 10, 0, 6, 13,
    ],
    [
        15, 1, 8, 14, 6, 11, 3, 4, 9, 7, 2, 13, 12, 0, 5, 10, 3, 13, 4, 7, 15, 2, 8, 15, 12, 0, 1,
        10, 6, 9, 11, 5, 0, 14, 7, 11, 10, 4, 13, 1, 5, 8, 12, 6, 9, 3, 2, 15, 13, 8, 10, 1, 3, 15,
        4, 2, 11, 6, 7, 12, 0, 5, 14, 9,
    ],
    [
        10, 0, 9, 14, 6, 3, 15, 5, 1, 13, 12, 7, 11, 4, 2, 8, 13, 7, 0, 9, 3, 4, 6, 10, 2, 8, 5,
        14, 12, 11, 15, 1, 13, 6, 4, 9, 8, 15, 3, 0, 11, 1, 2, 12, 5, 10, 14, 7, 1, 10, 13, 0, 6,
        9, 8, 7, 4, 15, 14, 3, 11, 5, 2, 12,
    ],
    [
        7, 13, 14, 3, 0, 6, 9, 10, 1, 2, 8, 5, 11, 12, 4, 15, 13, 8, 11, 5, 6, 15, 0, 3, 4, 7, 2,
        12, 1, 10, 14, 9, 10, 6, 9, 0, 12, 11, 7, 13, 15, 1, 3, 14, 5, 2, 8, 4, 3, 15, 0, 6, 10,
        10, 13, 8, 9, 4, 5, 11, 12, 7, 2, 14,
    ],
    [
        2, 12, 4, 1, 7, 10, 11, 6, 8, 5, 3, 15, 13, 0, 14, 9, 14, 11, 2, 12, 4, 7, 13, 1, 5, 0, 15,
        10, 3, 9, 8, 6, 4, 2, 1, 11, 10, 13, 7, 8, 15, 9, 12, 5, 6, 3, 0, 14, 11, 8, 12, 7, 1, 14,
        2, 13, 6, 15, 0, 9, 10, 4, 5, 3,
    ],
    [
        12, 1, 10, 15, 9, 2, 6, 8, 0, 13, 3, 4, 14, 7, 5, 11, 10, 15, 4, 2, 7, 12, 9, 5, 6, 1, 13,
        14, 0, 11, 3, 8, 9, 14, 15, 5, 2, 8, 12, 3, 7, 0, 4, 10, 1, 13, 11, 6, 4, 3, 2, 12, 9, 5,
        15, 10, 11, 14, 1, 7, 6, 0, 8, 13,
    ],
    [
        4, 11, 2, 14, 15, 0, 8, 13, 3, 12, 9, 7, 5, 10, 6, 1, 13, 0, 11, 7, 4, 9, 1, 10, 14, 3, 5,
        12, 2, 15, 8, 6, 1, 4, 11, 13, 12, 3, 7, 14, 10, 15, 6, 8, 0, 5, 9, 2, 6, 11, 13, 8, 1, 4,
        10, 7, 9, 5, 0, 15, 14, 2, 3, 12,
    ],
    [
        13, 2, 8, 4, 6, 15, 11, 1, 10, 9, 3, 14, 5, 0, 12, 7, 1, 15, 13, 8, 10, 3, 7, 4, 12, 5, 6,
        11, 0, 14, 9, 2, 7, 11, 4, 1, 9, 12, 14, 2, 0, 6, 10, 13, 15, 3, 5, 8, 2, 1, 14, 7, 4, 10,
        8, 13, 15, 12, 9, 0, 3, 5, 6, 11,
    ],
];

const KEY_RND_SHIFT: [u32; 16] = [1, 1, 2, 2, 2, 2, 2, 2, 1, 2, 2, 2, 2, 2, 2, 1];
const KEY_PERM_C: [u32; 28] = [
    56, 48, 40, 32, 24, 16, 8, 0, 57, 49, 41, 33, 25, 17, 9, 1, 58, 50, 42, 34, 26, 18, 10, 2, 59,
    51, 43, 35,
];
const KEY_PERM_D: [u32; 28] = [
    62, 54, 46, 38, 30, 22, 14, 6, 61, 53, 45, 37, 29, 21, 13, 5, 60, 52, 44, 36, 28, 20, 12, 4,
    27, 19, 11, 3,
];
const KEY_COMPRESSION: [u32; 48] = [
    13, 16, 10, 23, 0, 4, 2, 27, 14, 5, 20, 9, 22, 18, 11, 3, 25, 7, 15, 6, 26, 19, 12, 1, 40, 51,
    30, 36, 46, 54, 29, 39, 50, 44, 32, 47, 43, 48, 38, 55, 33, 52, 45, 41, 49, 35, 28, 31,
];

#[inline]
fn bitnum(a: &[u8], b: u32, c: u32) -> u32 {
    let index = (b / 32 * 4 + 3 - (b % 32) / 8) as usize;
    (((a[index] >> (7 - (b % 8))) & 1) as u32) << c
}

#[inline]
fn bitnum_intr(a: u32, b: u32, c: u32) -> u32 {
    ((a >> (31 - b)) & 1) << c
}

#[inline]
fn bitnum_intl(a: u32, b: u32, c: u32) -> u32 {
    (a.wrapping_shl(b) & 0x8000_0000) >> c
}

#[inline]
fn sbox_bit(a: u32) -> usize {
    ((a & 32) | ((a & 31) >> 1) | ((a & 1) << 4)) as usize
}

fn initial_permutation(input: &[u8; 8]) -> (u32, u32) {
    let s0 = bitnum(input, 57, 31)
        | bitnum(input, 49, 30)
        | bitnum(input, 41, 29)
        | bitnum(input, 33, 28)
        | bitnum(input, 25, 27)
        | bitnum(input, 17, 26)
        | bitnum(input, 9, 25)
        | bitnum(input, 1, 24)
        | bitnum(input, 59, 23)
        | bitnum(input, 51, 22)
        | bitnum(input, 43, 21)
        | bitnum(input, 35, 20)
        | bitnum(input, 27, 19)
        | bitnum(input, 19, 18)
        | bitnum(input, 11, 17)
        | bitnum(input, 3, 16)
        | bitnum(input, 61, 15)
        | bitnum(input, 53, 14)
        | bitnum(input, 45, 13)
        | bitnum(input, 37, 12)
        | bitnum(input, 29, 11)
        | bitnum(input, 21, 10)
        | bitnum(input, 13, 9)
        | bitnum(input, 5, 8)
        | bitnum(input, 63, 7)
        | bitnum(input, 55, 6)
        | bitnum(input, 47, 5)
        | bitnum(input, 39, 4)
        | bitnum(input, 31, 3)
        | bitnum(input, 23, 2)
        | bitnum(input, 15, 1)
        | bitnum(input, 7, 0);
    let s1 = bitnum(input, 56, 31)
        | bitnum(input, 48, 30)
        | bitnum(input, 40, 29)
        | bitnum(input, 32, 28)
        | bitnum(input, 24, 27)
        | bitnum(input, 16, 26)
        | bitnum(input, 8, 25)
        | bitnum(input, 0, 24)
        | bitnum(input, 58, 23)
        | bitnum(input, 50, 22)
        | bitnum(input, 42, 21)
        | bitnum(input, 34, 20)
        | bitnum(input, 26, 19)
        | bitnum(input, 18, 18)
        | bitnum(input, 10, 17)
        | bitnum(input, 2, 16)
        | bitnum(input, 60, 15)
        | bitnum(input, 52, 14)
        | bitnum(input, 44, 13)
        | bitnum(input, 36, 12)
        | bitnum(input, 28, 11)
        | bitnum(input, 20, 10)
        | bitnum(input, 12, 9)
        | bitnum(input, 4, 8)
        | bitnum(input, 62, 7)
        | bitnum(input, 54, 6)
        | bitnum(input, 46, 5)
        | bitnum(input, 38, 4)
        | bitnum(input, 30, 3)
        | bitnum(input, 22, 2)
        | bitnum(input, 14, 1)
        | bitnum(input, 6, 0);
    (s0, s1)
}

fn inverse_permutation(s0: u32, s1: u32) -> [u8; 8] {
    let mut data = [0u8; 8];
    data[3] = (bitnum_intr(s1, 7, 7)
        | bitnum_intr(s0, 7, 6)
        | bitnum_intr(s1, 15, 5)
        | bitnum_intr(s0, 15, 4)
        | bitnum_intr(s1, 23, 3)
        | bitnum_intr(s0, 23, 2)
        | bitnum_intr(s1, 31, 1)
        | bitnum_intr(s0, 31, 0)) as u8;
    data[2] = (bitnum_intr(s1, 6, 7)
        | bitnum_intr(s0, 6, 6)
        | bitnum_intr(s1, 14, 5)
        | bitnum_intr(s0, 14, 4)
        | bitnum_intr(s1, 22, 3)
        | bitnum_intr(s0, 22, 2)
        | bitnum_intr(s1, 30, 1)
        | bitnum_intr(s0, 30, 0)) as u8;
    data[1] = (bitnum_intr(s1, 5, 7)
        | bitnum_intr(s0, 5, 6)
        | bitnum_intr(s1, 13, 5)
        | bitnum_intr(s0, 13, 4)
        | bitnum_intr(s1, 21, 3)
        | bitnum_intr(s0, 21, 2)
        | bitnum_intr(s1, 29, 1)
        | bitnum_intr(s0, 29, 0)) as u8;
    data[0] = (bitnum_intr(s1, 4, 7)
        | bitnum_intr(s0, 4, 6)
        | bitnum_intr(s1, 12, 5)
        | bitnum_intr(s0, 12, 4)
        | bitnum_intr(s1, 20, 3)
        | bitnum_intr(s0, 20, 2)
        | bitnum_intr(s1, 28, 1)
        | bitnum_intr(s0, 28, 0)) as u8;
    data[7] = (bitnum_intr(s1, 3, 7)
        | bitnum_intr(s0, 3, 6)
        | bitnum_intr(s1, 11, 5)
        | bitnum_intr(s0, 11, 4)
        | bitnum_intr(s1, 19, 3)
        | bitnum_intr(s0, 19, 2)
        | bitnum_intr(s1, 27, 1)
        | bitnum_intr(s0, 27, 0)) as u8;
    data[6] = (bitnum_intr(s1, 2, 7)
        | bitnum_intr(s0, 2, 6)
        | bitnum_intr(s1, 10, 5)
        | bitnum_intr(s0, 10, 4)
        | bitnum_intr(s1, 18, 3)
        | bitnum_intr(s0, 18, 2)
        | bitnum_intr(s1, 26, 1)
        | bitnum_intr(s0, 26, 0)) as u8;
    data[5] = (bitnum_intr(s1, 1, 7)
        | bitnum_intr(s0, 1, 6)
        | bitnum_intr(s1, 9, 5)
        | bitnum_intr(s0, 9, 4)
        | bitnum_intr(s1, 17, 3)
        | bitnum_intr(s0, 17, 2)
        | bitnum_intr(s1, 25, 1)
        | bitnum_intr(s0, 25, 0)) as u8;
    data[4] = (bitnum_intr(s1, 0, 7)
        | bitnum_intr(s0, 0, 6)
        | bitnum_intr(s1, 8, 5)
        | bitnum_intr(s0, 8, 4)
        | bitnum_intr(s1, 16, 3)
        | bitnum_intr(s0, 16, 2)
        | bitnum_intr(s1, 24, 1)
        | bitnum_intr(s0, 24, 0)) as u8;
    data
}

fn f(state: u32, key: &[u8; 6]) -> u32 {
    let t1 = bitnum_intl(state, 31, 0)
        | ((state & 0xf000_0000) >> 1)
        | bitnum_intl(state, 4, 5)
        | bitnum_intl(state, 3, 6)
        | ((state & 0x0f00_0000) >> 3)
        | bitnum_intl(state, 8, 11)
        | bitnum_intl(state, 7, 12)
        | ((state & 0x00f0_0000) >> 5)
        | bitnum_intl(state, 12, 17)
        | bitnum_intl(state, 11, 18)
        | ((state & 0x000f_0000) >> 7)
        | bitnum_intl(state, 16, 23);
    let t2 = bitnum_intl(state, 15, 0)
        | ((state & 0x0000_f000) << 15)
        | bitnum_intl(state, 20, 5)
        | bitnum_intl(state, 19, 6)
        | ((state & 0x0000_0f00) << 13)
        | bitnum_intl(state, 24, 11)
        | bitnum_intl(state, 23, 12)
        | ((state & 0x0000_00f0) << 11)
        | bitnum_intl(state, 28, 17)
        | bitnum_intl(state, 27, 18)
        | ((state & 0x0000_000f) << 9)
        | bitnum_intl(state, 0, 23);

    let k0 = ((t1 >> 24) & 0xff) as u8 ^ key[0];
    let k1 = ((t1 >> 16) & 0xff) as u8 ^ key[1];
    let k2 = ((t1 >> 8) & 0xff) as u8 ^ key[2];
    let k3 = ((t2 >> 24) & 0xff) as u8 ^ key[3];
    let k4 = ((t2 >> 16) & 0xff) as u8 ^ key[4];
    let k5 = ((t2 >> 8) & 0xff) as u8 ^ key[5];

    let state = ((SBOX[0][sbox_bit(k0 as u32 >> 2)] as u32) << 28)
        | ((SBOX[1][sbox_bit(((k0 as u32 & 0x03) << 4) | (k1 as u32 >> 4))] as u32) << 24)
        | ((SBOX[2][sbox_bit(((k1 as u32 & 0x0f) << 2) | (k2 as u32 >> 6))] as u32) << 20)
        | ((SBOX[3][sbox_bit(k2 as u32 & 0x3f)] as u32) << 16)
        | ((SBOX[4][sbox_bit(k3 as u32 >> 2)] as u32) << 12)
        | ((SBOX[5][sbox_bit(((k3 as u32 & 0x03) << 4) | (k4 as u32 >> 4))] as u32) << 8)
        | ((SBOX[6][sbox_bit(((k4 as u32 & 0x0f) << 2) | (k5 as u32 >> 6))] as u32) << 4)
        | (SBOX[7][sbox_bit(k5 as u32 & 0x3f)] as u32);

    bitnum_intl(state, 15, 0)
        | bitnum_intl(state, 6, 1)
        | bitnum_intl(state, 19, 2)
        | bitnum_intl(state, 20, 3)
        | bitnum_intl(state, 28, 4)
        | bitnum_intl(state, 11, 5)
        | bitnum_intl(state, 27, 6)
        | bitnum_intl(state, 16, 7)
        | bitnum_intl(state, 0, 8)
        | bitnum_intl(state, 14, 9)
        | bitnum_intl(state, 22, 10)
        | bitnum_intl(state, 25, 11)
        | bitnum_intl(state, 4, 12)
        | bitnum_intl(state, 17, 13)
        | bitnum_intl(state, 30, 14)
        | bitnum_intl(state, 9, 15)
        | bitnum_intl(state, 1, 16)
        | bitnum_intl(state, 7, 17)
        | bitnum_intl(state, 23, 18)
        | bitnum_intl(state, 13, 19)
        | bitnum_intl(state, 31, 20)
        | bitnum_intl(state, 26, 21)
        | bitnum_intl(state, 2, 22)
        | bitnum_intl(state, 8, 23)
        | bitnum_intl(state, 18, 24)
        | bitnum_intl(state, 12, 25)
        | bitnum_intl(state, 29, 26)
        | bitnum_intl(state, 5, 27)
        | bitnum_intl(state, 21, 28)
        | bitnum_intl(state, 10, 29)
        | bitnum_intl(state, 3, 30)
        | bitnum_intl(state, 24, 31)
}

fn crypt(input: &[u8; 8], key: &[[u8; 6]; 16]) -> [u8; 8] {
    let (mut s0, mut s1) = initial_permutation(input);
    for idx in 0..15 {
        let previous_s1 = s1;
        s1 = f(s1, &key[idx]) ^ s0;
        s0 = previous_s1;
    }
    s0 = f(s1, &key[15]) ^ s0;
    inverse_permutation(s0, s1)
}

fn key_schedule(key: &[u8], decrypt: bool) -> [[u8; 6]; 16] {
    let mut schedule = [[0u8; 6]; 16];
    let mut c = 0u32;
    let mut d = 0u32;
    for i in 0..28 {
        c |= bitnum(key, KEY_PERM_C[i], 31 - i as u32);
        d |= bitnum(key, KEY_PERM_D[i], 31 - i as u32);
    }
    for i in 0..16 {
        let shift = KEY_RND_SHIFT[i];
        c = ((c.wrapping_shl(shift) | (c >> (28 - shift))) & 0xffff_fff0) as u32;
        d = ((d.wrapping_shl(shift) | (d >> (28 - shift))) & 0xffff_fff0) as u32;
        let target = if decrypt { 15 - i } else { i };
        for j in 0..24 {
            let bit = bitnum_intr(c, KEY_COMPRESSION[j], 7 - (j % 8) as u32);
            schedule[target][j / 8] |= (bit & 0xff) as u8;
        }
        for j in 24..48 {
            let bit = bitnum_intr(d, KEY_COMPRESSION[j] - 27, 7 - (j % 8) as u32);
            schedule[target][j / 8] |= (bit & 0xff) as u8;
        }
    }
    schedule
}

fn tripledes_setup(key: &[u8; 24], decrypt: bool) -> [[[u8; 6]; 16]; 3] {
    if decrypt {
        [
            key_schedule(&key[16..24], true),
            key_schedule(&key[8..16], false),
            key_schedule(&key[0..8], true),
        ]
    } else {
        [
            key_schedule(&key[0..8], false),
            key_schedule(&key[8..16], true),
            key_schedule(&key[16..24], false),
        ]
    }
}

fn tripledes_block(block: &[u8; 8], schedule: &[[[u8; 6]; 16]; 3]) -> [u8; 8] {
    let mut data = *block;
    for stage in schedule {
        data = crypt(&data, stage);
    }
    data
}

fn qmc1_xor(bytes: &[u8]) -> Vec<u8> {
    bytes
        .iter()
        .enumerate()
        .map(|(index, byte)| {
            let key_index = if index > 0x7fff {
                (index % 0x7fff) & 0x7f
            } else {
                index & 0x7f
            };
            byte ^ QMC1_KEY[key_index]
        })
        .collect()
}

fn decrypt_local_bytes(bytes: &[u8]) -> Option<Vec<u8>> {
    let decoded = qmc1_xor(bytes);
    // 本地缓存 QMC1 异或后带 `[offset:0]\n` 前缀（11 字节）。
    let payload = if decoded.starts_with(b"[offset:") {
        let newline = decoded.iter().take(64).position(|byte| *byte == b'\n')?;
        &decoded[newline + 1..]
    } else if decoded.len() > 11 {
        &decoded[11..]
    } else {
        return None;
    };
    let schedule = tripledes_setup(QRC_KEY, true);
    let mut plain = Vec::with_capacity(payload.len());
    for chunk in payload.chunks(8) {
        let mut block = [0u8; 8];
        block[..chunk.len()].copy_from_slice(chunk);
        plain.extend_from_slice(&tripledes_block(&block, &schedule));
    }
    let mut decoder = ZlibDecoder::new(plain.as_slice());
    let mut xml = Vec::new();
    decoder.read_to_end(&mut xml).ok()?;
    Some(xml)
}

/// 解密本地 QQ 音乐 QRC 缓存字节，返回压缩包内的 XML 文本。
pub(crate) fn decrypt_local_qrc(bytes: &[u8]) -> Option<String> {
    if bytes.starts_with(b"<?xml") || bytes.starts_with(b"<QrcInfos") {
        return Some(
            String::from_utf8_lossy(bytes)
                .trim_start_matches('\u{feff}')
                .to_string(),
        );
    }
    let xml = decrypt_local_bytes(bytes)?;
    let text = String::from_utf8_lossy(&xml);
    Some(text.trim_start_matches('\u{feff}').to_string())
}

fn decode_xml_entities(text: &str) -> String {
    if !text.contains('&') {
        return text.to_string();
    }
    let mut output = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(index) = rest.find('&') {
        output.push_str(&rest[..index]);
        rest = &rest[index + 1..];
        let Some(end) = rest.find(';') else {
            output.push('&');
            continue;
        };
        let entity = &rest[..end];
        let decoded = match entity {
            "amp" => Some('&'),
            "lt" => Some('<'),
            "gt" => Some('>'),
            "quot" => Some('"'),
            "apos" => Some('\''),
            _ if entity.starts_with("#x") || entity.starts_with("#X") => {
                u32::from_str_radix(&entity[2..], 16)
                    .ok()
                    .and_then(char::from_u32)
            }
            _ if entity.starts_with('#') => {
                entity[1..].parse::<u32>().ok().and_then(char::from_u32)
            }
            _ => None,
        };
        match decoded {
            Some(ch) => {
                output.push(ch);
                rest = &rest[end + 1..];
            }
            None => {
                output.push('&');
            }
        }
    }
    output.push_str(rest);
    output
}

/// 去掉 QRC 行内的逐字时间戳 `(start,duration)`，保留歌词正文与空格。
fn strip_word_timestamps(line: &str) -> String {
    let chars: Vec<char> = line.chars().collect();
    let mut output = String::with_capacity(line.len());
    let mut index = 0;
    while index < chars.len() {
        if chars[index] == '(' {
            let mut cursor = index + 1;
            let start_digits = cursor;
            while cursor < chars.len() && chars[cursor].is_ascii_digit() {
                cursor += 1;
            }
            if cursor > start_digits && cursor < chars.len() && chars[cursor] == ',' {
                let mut end_cursor = cursor + 1;
                let duration_digits = end_cursor;
                while end_cursor < chars.len() && chars[end_cursor].is_ascii_digit() {
                    end_cursor += 1;
                }
                if end_cursor > duration_digits
                    && end_cursor < chars.len()
                    && chars[end_cursor] == ')'
                {
                    index = end_cursor + 1;
                    continue;
                }
            }
        }
        output.push(chars[index]);
        index += 1;
    }
    output.trim().to_string()
}

/// 解析解密后的 QRC XML 为标准 [`Lyrics`] 行时间轴。
pub(crate) fn parse_qrc_xml(xml: &str) -> Option<Lyrics> {
    let start_marker = "LyricContent=\"";
    let start = xml.find(start_marker)? + start_marker.len();
    let end = xml[start..].find("\"/>")? + start;
    let content = decode_xml_entities(&xml[start..end]);

    let total_ms = xml
        .find("SaveTime=\"")
        .and_then(|index| {
            let rest = &xml[index + "SaveTime=\"".len()..];
            let end = rest.find('"')?;
            rest[..end].trim().parse::<u64>().ok()
        })
        .map(|seconds| seconds.saturating_mul(1000))
        .filter(|ms| *ms > 0);

    let mut timed: Vec<(u64, u64, String)> = Vec::new();
    for raw_line in content.lines() {
        let line = raw_line.trim_start_matches('\u{feff}').trim_start();
        let Some(rest) = line.strip_prefix('[') else {
            continue;
        };
        let Some(close) = rest.find(']') else {
            continue;
        };
        let header = &rest[..close];
        let Some((start_text, duration_text)) = header.split_once(',') else {
            continue;
        };
        let (Ok(start_ms), Ok(duration_ms)) = (
            start_text.trim().parse::<u64>(),
            duration_text.trim().parse::<u64>(),
        ) else {
            continue;
        };
        let text = strip_word_timestamps(&rest[close + 1..]);
        if text.is_empty() {
            continue;
        }
        timed.push((start_ms, duration_ms, text));
    }
    if timed.is_empty() {
        return None;
    }
    timed.sort_by_key(|entry| entry.0);
    let mut lines: Vec<LyricLine> = timed
        .into_iter()
        .map(|(start_ms, duration_ms, text)| LyricLine {
            start_ms,
            end_ms: start_ms.saturating_add(duration_ms),
            text,
        })
        .collect();
    let total = total_ms.or_else(|| lines.last().map(|line| line.end_ms));
    for index in 0..lines.len() {
        if lines[index].end_ms <= lines[index].start_ms {
            lines[index].end_ms = lines
                .get(index + 1)
                .map(|next| next.start_ms)
                .or(total)
                .unwrap_or(lines[index].start_ms);
        }
    }
    Some(Lyrics {
        total_ms: total.filter(|ms| *ms > 0),
        lines,
    })
}

#[cfg(test)]
pub(crate) fn encrypt_local_qrc_for_test(xml: &str) -> Vec<u8> {
    use flate2::write::ZlibEncoder;
    use flate2::Compression;
    use std::io::Write;

    let mut encoder = ZlibEncoder::new(Vec::new(), Compression::default());
    encoder.write_all(xml.as_bytes()).unwrap();
    let compressed = encoder.finish().unwrap();
    let schedule = tripledes_setup(QRC_KEY, false);
    let mut encrypted = Vec::new();
    for chunk in compressed.chunks(8) {
        let mut block = [0u8; 8];
        block[..chunk.len()].copy_from_slice(chunk);
        encrypted.extend_from_slice(&tripledes_block(&block, &schedule));
    }
    let mut plain = b"[offset:0]\n".to_vec();
    plain.extend_from_slice(&encrypted);
    qmc1_xor(&plain)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn encrypt_local_qrc(xml: &str) -> Vec<u8> {
        encrypt_local_qrc_for_test(xml)
    }

    #[test]
    fn decrypts_and_parses_local_qrc_round_trip() {
        let xml = concat!(
            "<?xml version=\"1.0\" encoding=\"utf-8\"?>\n",
            "<QrcInfos>\n<QrcHeadInfo SaveTime=\"263\" Version=\"100\"/>\n",
            "<LyricInfo LyricCount=\"1\">\n",
            "<Lyric_1 LyricType=\"1\" LyricContent=\"",
            "[ti:Overcompensate (Live in Columbus)]\n[ar:twenty one pilots]\n[offset:0]\n",
            "[1063,1167]Produced (1063,32)by：(1095,239)Paul (1334,240)Meany/(1574,192)Tyler (1766,240)Joseph(2006,224)\n",
            "[40558,3276]Diese (40558,456)kleine (41014,429)Insel (41443,504)hat (41947,312)mich (42256,231)verwandelt(42487,300)\n",
            "\"/>"
        );
        let encrypted = encrypt_local_qrc(xml);
        let decrypted = decrypt_local_qrc(&encrypted).expect("应解密成功");
        assert!(decrypted.contains("<QrcInfos>"));
        let lyrics = parse_qrc_xml(&decrypted).expect("应解析 QRC 歌词");
        assert_eq!(lyrics.total_ms, Some(263_000));
        assert_eq!(lyrics.lines.len(), 2);
        assert_eq!(lyrics.lines[0].start_ms, 1063);
        assert_eq!(lyrics.lines[0].end_ms, 2230);
        assert_eq!(lyrics.lines[0].text, "Produced by：Paul Meany/Tyler Joseph");
        assert_eq!(
            lyrics.line_at(36_000).map(|line| line.text.as_str()),
            Some("Produced by：Paul Meany/Tyler Joseph")
        );
        assert_eq!(
            lyrics.lines[1].text,
            "Diese kleine Insel hat mich verwandelt"
        );
    }

    #[test]
    fn parses_xml_entities_and_preserves_literal_parentheses() {
        let xml = "<QrcHeadInfo SaveTime=\"12\"/><Lyric_1 LyricType=\"1\" LyricContent=\"[0,1000]Hello (0,100)&quot;World&quot; (100,200)(Live)\"/>";
        let lyrics = parse_qrc_xml(xml).expect("应解析");
        assert_eq!(lyrics.lines[0].text, "Hello \"World\" (Live)");
        assert_eq!(lyrics.total_ms, Some(12_000));
    }
}
