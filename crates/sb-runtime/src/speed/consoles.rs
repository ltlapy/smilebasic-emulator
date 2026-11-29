//! The costs measured on the two consoles, as [`Costs`] tables.

use super::{Costs, FRAME_PS};

// From TPERF and TEST65 on a Switch 2 and a Switch 1, from TEST67 and
// TEST69, which time single commands at several sizes, and from TEST68's
// Hangul library on a Switch 2. The Switch 2 ran TEST67 to TEST69
// docked and TPERF handheld; the Switch 1 ran the others handheld.
pub(super) const SWITCH2: Costs = Costs {
    instruction: 9_700,
    statement: 6_500,
    for_credit: 78_900,
    def_statement: 5_500,
    def_call: 72_000,
    def_value: 19_400,
    builtin: 26_400,
    builtin_arg: 11_500,
    element: 17_400,
    extra_index: 43_000,
    // TEST69's and TEST70's rows of S$[I] and ASC, with ASC charged as
    // no call, and TEST70's IF..THEN rows and HGCNV$'s search loop,
    // within 10% but T$=S$[I] and C%=MS%[ASC(S$[I%])], 14% apart.
    str_element: 43_000,
    element_test: 73_000,
    // TEST69's FILL of 1000 and 100000 elements.
    fill_element: 914,
    lookup: 146_400,
    // TEST71's joins of two short strings and of one growing to 2000
    // characters. HGCNV$ and HGREV$ within 7%, and VSTR as before.
    join: 85_000,
    chr: 125_000,
    // TEST71's STR$, FORMAT$, VAL, INSTR, HEX$ and MID$, each alone, and
    // the rest of COSTLY, each alone.
    costly: [
        210_900, 136_700, 89_300, 83_400, 45_900, 67_200, 93_500, 125_500, 6_500, 313_000, 95_000,
        95_000, 83_200, 83_200, 85_300_000,
    ],
    // SIN, COS and SQR alone in TEST71, TEST72 and TEST74, TEST72's SIN
    // of 1000000.5, and the rest of CHEAP, each alone. UNVERIFIED: TAN as
    // SIN.
    cheap: [
        5_300, 6_800, 5_300, 16_000, 0, 9_000, 22_400, 26_000, 38_700, 38_700,
    ],
    trig_reduce: 39_600,
    join_char: 447,
    // The cost of a join before TEST71: TEST69's HGIMEUPDATE, which tests
    // K$!="", within 7%. UNVERIFIED: TEST71's IF S$[I]==K$ costs no
    // more than a comparison of numbers.
    str_compare: 121_000,
    clock: 5_000,
    query: 48_500,
    rnd: 21_000,
    rndf: 21_000,
    setter: 108_800,
    locate: 23_600,
    locate_screen: 35_700,
    color: 20_700,
    color_screen: 28_100,
    tofs: 54_400,
    sprot: 75_000,
    spcolor: 73_900,
    sphome: 89_400,
    splink: 92_200,
    sphide: 58_200,
    spunlink: 58_100,
    spstop: 57_100,
    spcol: 35_000,
    spcolvec: 55_500,
    trot: 29_000,
    tscale: 45_000,
    thome: 42_600,
    tcolor: 26_000,
    tcopy: 360_000,
    lclip: 69_500,
    touch: 114_400,
    dtread: 114_600,
    spshow: 57_700,
    spvar: 44_300,
    spchr: 87_300,
    stick: 67_100,
    spofs_out: 66_300,
    pixel: 51_000,
    pixel_get: 51_000,
    peek: 40_500,
    spofs: 102_100,
    // TEST69's SPSCALE, which costs less than the other setters.
    spscale: 94_200,
    spset: 111_100,
    spset_arg: 28_400,
    spset_new: 65_900,
    spset_search: 60_500,
    spset_scan: 2_140,
    spclr: 116_700,
    // TEST70's SPCLR of 1, 100, 1000 and 4096 free sprites. TEST69's
    // SPCLR of 1000 sprites in use comes within 8%.
    spclr_range: [
        123_300,
        4_253_000,
        25_646_000,
        52_388_000,
        107_241_000,
        222_217_000,
    ],
    sphitsp: 612_300,
    sphitsp_pair: 48_700,
    spanim: 540_000,
    spanim_near: 168_700,
    // TEST71's PRINT of one character, and TEST69's PRINT of 1000
    // characters and TPERF's TPRINT, which TEST72's LOCATE with a screen
    // leaves 3% fast with 22 ns per character.
    print: 67_000,
    print_char: 22_500,
    // TEST69's PRINT that scrolls a 50x30 console 19 times, 56 us, and
    // TEST68's and TEST69's PRINTs that scroll a 25x15 one 25 times.
    print_scroll: 329_000,
    print_scroll_cell: 1_737,
    tput: 128_000,
    tfill: 156_000,
    tfill_cell: 18_480,
    scroll_cell: 2_500,
    // TEST67's GFILL of 8, 32 and 128 pixels.
    grp: 125_000,
    // TEST71's GCOPY 16 to 64 pixels wide at x 16; 128 wide costs 10%
    // more per pixel.
    copy: 180_000,
    row: 1_000,
    // TEST70's and TEST71's GCLS under a 100x100 GCLIP, and TEST71's
    // GCLIP alone.
    gcls: 1_525_000,
    clip: [6_700, 47_000],
    fill_px: 458,
    copy_px: 1_120,
    // TPERF's GCOPY of 48x48 at random places. On a Switch 2 it costs the
    // same for any pattern.
    copy_key_px: 1_350,
    key_pattern: false,
    key_ink_px: 0,
    key_mixed_row: 0,
    key_regular: 0,
    key_irregular: 0,
    alpha_px: 8_900,
    copy_alpha_px: 9_290,
    tri: 166_700,
    tri_row: 15_600,
    tri_px: 426,
    tri_sloped_px: 895,
    // Lines 20x10 to 300x300 every way. Steep ones cost no more.
    line: 76_000,
    line_px: 4_580,
    line_row: 2_830,
    line_steep: 0,
    line_flat_px: 1_515,
    circle: 227_000,
    circle_px: 2_100,
    load_px: 780,
    load_index_px: 1_233,
    // TEST68's and TEST69's LOADG and HGLOAD of fonts from 512x312 to
    // 2048x1376 and TEST69's LOADG of a 512x512 image of noise (13.9 ms,
    // twice an empty one): all within 10%. UNVERIFIED: TEST69's empty
    // image, which SmileBASIC 4 saved itself, took 6.9 ms, half again what
    // the size of the file the emulator saves for it gives.
    loadg: 319_000_000,
    loadg_px: 15_150,
    // TEST69's and TEST70's images of noise load as fast as each other on
    // the console, but the emulator saves them 901070 and 725652 bytes
    // long: the cost per byte between them leaves them 5% slow and 9% fast.
    loadg_byte: 11_500,
    char_px: 4_150,
    char16_px: 8_540,
    // TEST73's GPUTCHR of 1 and 20 user-defined characters of 16 pixels
    // and of 1 at twice the size, in modes 1 to 3, and its screens of 8
    // lines of 16 and of 8 pixels in modes 0 to 4, with spaces. Modes 1
    // and 3 cost by the ink drawn, which the meter does not count: in
    // mode 1 NotoSans' lines cost 25% more than Galmuri11's lines, and
    // in mode 3 Galmuri11's lines cost 15% less than its single Hangul
    // syllables give.
    user_row: [45_000, 28_000, 51_800, 13_200, 25_100],
    user_char_px: [6_830, 1_620, 15_540, 21_330, 16_850],
    own_blend_row: [51_800, 52_800, 25_100],
    own_blend_px: [15_540, 14_500, 16_930],
    // TEST73's GCOPY with a color of 11x11, 12x16 and 16x16 pixels in
    // modes 1 to 3, and of a box of 11x11 and 16x16 in modes 0 and 4.
    copy_color_px: [5_900, 6_600, 15_860, 20_010, 15_860],
    // TEST67's GPAINT of 128x128 and 512x512 and TEST69's GPAINT of 4x4
    // and 16x16, all within 7%.
    paint: 33_500_000,
    paint_px: 7_531,
    // TEST71's GFILL 8 to 128 pixels wide at x 16, 17, 20 and 24, and its
    // GCOPY 32 and 128 at x 17. TEST69's blended GFILL 32 costs no more.
    // TEST70's GFILL 128 wide at 10 places in turn costs 30% more.
    // TEST72's GFILL 32 at x 18, 22 and 26 cost the same as one at x 17.
    place: by_column(
        [0, 3_850, 1_200, 740, 23_000],
        [0, 3_850, 1_550, 890, 14_000],
        &[],
    ),
    place_alpha_pct: 0,
    place_copy_pct: 60,
    // TEST71's GFILL and blended GFILL at random places.
    cold_row: 10_100,
    cold_alpha_px: 100,
    cold_line_row: 3_800,
    // TEST69's SPOFS over 1000 sprites needs none.
    far_sprite: 0,
    layer: 8_000_000,
    // EXEC of slots of 600 to 16000 characters of code after LOAD, and of
    // HGLIB.PRG with its set-up code; TEST69's EXEC of a file of DATA
    // strings.
    exec: 65_000_000,
    compile_token: 208_200,
    compile_text_char: 28_000,
    // LOAD of files of 600 to 73914 bytes, and EXEC of files taken as LOAD
    // and EXEC of the slot together.
    read: 305_000_000,
    read_byte: 74_700,
    // LOADV of programs of 2648 to 101357 bytes, and of a 512x352 GRP.
    loadv_char: 55_000,
    loadv_element: 65_000,
    // TEST69's to TEST71's first EXEC and LOADG of each file, TEST70's
    // and TEST71's first LOADG of 725652 bytes of noise as the emulator
    // saves it, and the first LOADV and EXEC of files of 48 to 101357
    // bytes.
    first_exec: 1_200_000_000,
    first_file: 350_000_000,
    first_byte: 9_250,
    run: 0,
};

pub(super) const SWITCH1: Costs = Costs {
    instruction: 28_000,
    statement: 6_000,
    for_credit: 245_600,
    def_statement: 5_000,
    def_call: 166_000,
    def_value: 106_400,
    builtin: 28_300,
    builtin_arg: 55_000,
    element: 54_300,
    extra_index: 138_000,
    // As for the Switch 2.
    str_element: 38_000,
    element_test: 215_000,
    fill_element: 1_990,
    lookup: 318_800,
    // As for the Switch 2.
    join: 124_000,
    chr: 380_000,
    costly: [
        526_500,
        291_700,
        204_900,
        197_600,
        69_400,
        123_300,
        136_000,
        276_000,
        31_700,
        715_000,
        195_500,
        195_500,
        178_000,
        178_000,
        164_500_000,
    ],
    cheap: [
        14_000, 39_000, 14_000, 0, 0, 54_000, 78_000, 130_000, 64_000, 62_500,
    ],
    // SIN of 1 to 1000000.5 costs 42 to 87 ns more than of 0.5.
    trig_reduce: 70_000,
    join_char: 910,
    str_compare: 212_000,
    clock: 5_000,
    query: 121_000,
    rnd: 48_200,
    // Between TEST71's RNDF() and TEST76's Q#=RNDF(), 117 and 159 ns.
    rndf: 72_000,
    setter: 392_900,
    locate: 48_500,
    locate_screen: 126_900,
    color: 32_900,
    color_screen: 79_100,
    tofs: 136_800,
    sprot: 166_600,
    spcolor: 215_200,
    sphome: 254_600,
    splink: 230_400,
    sphide: 157_700,
    spunlink: 161_900,
    spstop: 150_800,
    spcol: 76_400,
    spcolvec: 149_800,
    trot: 56_600,
    tscale: 121_700,
    thome: 130_600,
    tcolor: 57_300,
    tcopy: 880_000,
    lclip: 195_000,
    touch: 317_700,
    dtread: 330_900,
    spshow: 160_200,
    spvar: 86_200,
    spchr: 194_000,
    stick: 179_300,
    spofs_out: 168_000,
    // TEST71's and TEST74's GPSET and GPGET.
    pixel: 180_000,
    pixel_get: 135_000,
    peek: 90_000,
    // TEST67's and TEST69's SPOFS of one sprite.
    spofs: 306_000,
    spscale: 280_200,
    spset: 383_500,
    spset_arg: 57_000,
    spset_new: 261_000,
    spset_search: 248_000,
    spset_scan: 4_320,
    spclr: 300_600,
    // As for the Switch 2.
    spclr_range: [
        358_000,
        16_603_000,
        88_300_000,
        191_728_000,
        501_600_000,
        1_499_745_000,
    ],
    sphitsp: 1_373_700,
    sphitsp_pair: 111_000,
    spanim: 840_000,
    spanim_near: 615_000,
    print: 158_000,
    print_char: 41_300,
    // TEST69's two PRINTs that scroll, as for the Switch 2.
    print_scroll: 752_000,
    print_scroll_cell: 4_076,
    tput: 440_000,
    tfill: 374_000,
    tfill_cell: 32_700,
    scroll_cell: 4_900,
    // As for the Switch 2.
    grp: 193_000,
    copy: 340_000,
    row: 23_000,
    gcls: 193_000,
    clip: [23_000, 153_000],
    fill_px: 955,
    copy_px: 2_100,
    // GCOPY of 48x48 boxes of stripes, a checkerboard and sprite images
    // at x 16, which TPERF's GCOPY of a pattern of lines at random places
    // fits. It pays nothing for where it draws.
    copy_key_px: 2_977,
    key_pattern: true,
    key_ink_px: 282,
    key_mixed_row: 20_700,
    key_regular: 965,
    key_irregular: 20_000,
    alpha_px: 17_500,
    copy_alpha_px: 22_400,
    // Triangles 40x36 of each shape, thin ones, and TEST71's triangles of
    // 8 rows.
    tri: 260_000,
    tri_row: 49_100,
    tri_px: 3_040,
    tri_sloped_px: 3_950,
    // Lines 20x10 to 300x300 every way.
    line: 325_000,
    line_px: 10_210,
    line_row: 1_770,
    line_steep: 18_000,
    line_flat_px: 2_320,
    circle: 500_000,
    circle_px: 5_000,
    load_px: 1_860,
    load_index_px: 2_810,
    // As for the Switch 2, from TEST69's rows.
    loadg: 1_142_000_000,
    loadg_px: 24_600,
    // As for the Switch 2.
    loadg_byte: 22_600,
    char_px: 15_760,
    char16_px: 24_360,
    // As for the Switch 2.
    user_row: [140_700, 133_800, 198_800, 36_600, 35_900],
    user_char_px: [19_600, 3_340, 33_060, 54_360, 45_710],
    own_blend_row: [198_800, 230_700, 35_900],
    own_blend_px: [33_060, 29_500, 40_100],
    copy_color_px: [13_400, 19_000, 35_740, 51_800, 32_500],
    paint: 93_500_000,
    paint_px: 16_110,
    // As for the Switch 2: 168 ns per row of 32 pixels at an odd column,
    // such as x 17, and 61 ns on a 4-pixel boundary. At 32 pixels each
    // column off a 4-pixel boundary costs the average of GFILL 32 at the
    // four places of that column from x 0 to 63, and column 3 also
    // includes TEST74's GFILL 32 at x 3, 19 and 35: the odd columns move
    // by up to a sixth from one run to the next. TEST69's blended GFILL
    // pays 18% of it, and its GCOPY at 10 places and TEST70's GCOPY at 64
    // places pay 65%, whereas TEST71's GCOPY at x 17 pays 138%.
    place: by_column(
        [6_800, 0, 168_000, 235_000, 182_000],
        [1_500, 0, 61_500, 235_000, 182_000],
        &[
            (1, 165_400),
            (2, 98_700),
            (3, 123_900),
            (5, 175_900),
            (6, 171_500),
            (7, 136_700),
            (9, 148_700),
            (10, 60_700),
            (11, 154_800),
            (13, 160_300),
            (14, 47_800),
            (15, 139_100),
        ],
    ),
    place_alpha_pct: 18,
    place_copy_pct: 65,
    cold_row: 38_500,
    cold_alpha_px: 3_290,
    cold_line_row: 5_700,
    // TEST69's SPOFS over 1000 sprites in order, and SPSET and SPCLR.
    far_sprite: 150_000,
    layer: 5_000_000,
    // As for the Switch 2, except HGLIB.PRG, which this console held in
    // another version.
    exec: 110_000_000,
    compile_token: 594_000,
    compile_text_char: 80_000,
    read: 1_300_000_000,
    read_byte: 190_000,
    loadv_char: 180_000,
    loadv_element: 247_000,
    first_exec: 2_150_000_000,
    first_file: 1_000_000_000,
    first_byte: 30_500,
    // Three or four frames from RUN to a program's first line, whereas a
    // Switch 2 and the emulator take two.
    // Whole frames, so that the program starts at the start of a frame.
    run: FRAME_PS * 2,
};

/// The row costs of [`Costs::place`] for each column of a left edge in its
/// 16: `off` for one off a 4-pixel boundary, `on` for one on it, and the
/// cost at 32 pixels wide for the columns `w32` names.
const fn by_column(off: [u64; 5], on: [u64; 5], w32: &[(usize, u64)]) -> [[u64; 5]; 16] {
    let mut table = [[0; 5]; 16];
    let mut x = 1;
    while x < 16 {
        table[x] = if x % 4 == 0 { on } else { off };
        x += 1;
    }
    let mut i = 0;
    while i < w32.len() {
        table[w32[i].0][2] = w32[i].1;
        i += 1;
    }
    table
}
