//! Builds libopus (the reference library of Xiph.Org, BSD-3-Clause; its COPYING beside its sources) from the source
//! folder `LARP_OPUS_SRC` names, by default `third-party/opus-1.5.2` of this workspace (the sources this build
//! compiles, their headers and their licence, as Xiph.Org released them). The float build, as its own CMake makes it, without its DNN parts (no deep PLC, no DRED,
//! no OSCE): the CELT, SILK and Opus sources its `*_sources.mk` name, the x86 fast paths with run-time detection
//! (`OPUS_HAVE_RTCD`, `CPU_INFO_BY_C`): SSE and SSE2 presumed on x86-64 as its CMake does, SSE4.1 and AVX2 asked of
//! the processor at the decoder's making, the AVX2 files compiled with their own flags (MSVC `/arch:AVX2`, else
//! `-mavx2 -mfma -mavx`), so one binary suits every x86-64 processor. Other targets: the plain C build.

use std::path::{Path, PathBuf};

/// A make line's continuation mark.
const BACKSLASH: char = 92 as char;

/// The source names a `*_sources.mk` lists under `var` (`VAR = \ a.c \ b.c`).
fn listed(root: &Path, mk: &str, var: &str) -> Vec<PathBuf> {
    let text = std::fs::read_to_string(root.join(mk)).unwrap_or_else(|e| panic!("libopus: {mk}: {e}"));
    let mut out = Vec::new();
    let mut inside = false;
    for line in text.lines() {
        let line = line.trim();
        if !inside {
            if let Some(rest) = line.strip_prefix(var) {
                let rest = rest.trim_start();
                if let Some(rest) = rest.strip_prefix('=') {
                    inside = true;
                    for word in rest.split_whitespace().filter(|w| *w != "\\") {
                        out.push(root.join(word));
                    }
                    if !line.ends_with(BACKSLASH) {
                        inside = false;
                    }
                }
            }
            continue;
        }
        for word in line.split_whitespace().filter(|w| *w != "\\") {
            out.push(root.join(word));
        }
        if !line.ends_with(BACKSLASH) {
            inside = false;
        }
    }
    out
}

fn main() {
    let root = std::env::var_os("LARP_OPUS_SRC").map(PathBuf::from).unwrap_or_else(|| {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..").join("third-party").join("opus-1.5.2")
    });
    println!("cargo:rerun-if-env-changed=LARP_OPUS_SRC");
    println!("cargo:rerun-if-changed=src/silk_fir_avx2.h");
    println!("cargo:rerun-if-changed={}", root.display());
    if !root.join("include").join("opus.h").exists() {
        panic!("libopus: no sources at {} (set LARP_OPUS_SRC)", root.display());
    }
    let arch = std::env::var("CARGO_CFG_TARGET_ARCH").unwrap_or_default();
    let msvc = std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc");
    let x86 = arch == "x86_64";

    let mut common: Vec<PathBuf> = Vec::new();
    common.extend(listed(&root, "celt_sources.mk", "CELT_SOURCES"));
    common.extend(listed(&root, "silk_sources.mk", "SILK_SOURCES"));
    common.extend(listed(&root, "silk_sources.mk", "SILK_SOURCES_FLOAT"));
    common.extend(listed(&root, "opus_sources.mk", "OPUS_SOURCES"));
    common.extend(listed(&root, "opus_sources.mk", "OPUS_SOURCES_FLOAT"));
    let mut avx2: Vec<PathBuf> = Vec::new();
    let mut sse41: Vec<PathBuf> = Vec::new();
    if x86 {
        common.extend(listed(&root, "celt_sources.mk", "CELT_SOURCES_X86_RTCD"));
        common.extend(listed(&root, "celt_sources.mk", "CELT_SOURCES_SSE"));
        common.extend(listed(&root, "celt_sources.mk", "CELT_SOURCES_SSE2"));
        common.extend(listed(&root, "silk_sources.mk", "SILK_SOURCES_X86_RTCD"));
        sse41.extend(listed(&root, "celt_sources.mk", "CELT_SOURCES_SSE4_1"));
        sse41.extend(listed(&root, "silk_sources.mk", "SILK_SOURCES_SSE4_1"));
        avx2.extend(listed(&root, "celt_sources.mk", "CELT_SOURCES_AVX2"));
        avx2.extend(listed(&root, "silk_sources.mk", "SILK_SOURCES_AVX2"));
        avx2.extend(listed(&root, "silk_sources.mk", "SILK_SOURCES_FLOAT_AVX2"));
    }
    let release = std::env::var("PROFILE").as_deref() == Ok("release");

    // Prefer clang-cl for the native Windows release decoder when installed.
    // Keep cc's explicit CC / CC_PREFER_CLANG_CL_OVER_MSVC choices and the
    // normal cl.exe fallback. Never change the compiler for cross builds.
    let prefer_clang = release
        && std::env::var("TARGET").as_deref() == Ok("x86_64-pc-windows-msvc")
        && std::env::var("HOST") == std::env::var("TARGET")
        && std::process::Command::new("clang-cl.exe")
            .arg("--version")
            .output()
            .is_ok_and(|o| o.status.success());
    if release && x86 && msvc {
        add_decoder_dispatch(&mut common, &mut avx2);
    }
    if x86 {
        add_audio_dispatch(&root, &mut common, &mut avx2);
    }
    let setup = |b: &mut cc::Build| {
        b.prefer_clang_cl_over_msvc(prefer_clang);
        b.include(root.join("include"))
            .include(&root)
            .include(root.join("celt"))
            .include(root.join("silk"))
            .include(root.join("silk").join("float"))
            .include(root.join("src"))
            .define("OPUS_BUILD", None)
            .define("USE_ALLOCA", None)
            .define("HAVE_LRINTF", None)
            .define("HAVE_LRINT", None)
            .warnings(false)
            .opt_level(2);
        if !release {
            b.define("ENABLE_HARDENING", None);
        }
        if release && x86 && msvc && b.get_compiler().is_like_clang_cl() {
            b.flag("/clang:-fno-math-errno");
        }
        if x86 {
            b.define("OPUS_HAVE_RTCD", None)
                .define("CPU_INFO_BY_C", None)
                .define("OPUS_X86_MAY_HAVE_SSE", None)
                .define("OPUS_X86_MAY_HAVE_SSE2", None)
                .define("OPUS_X86_PRESUME_SSE", None)
                .define("OPUS_X86_PRESUME_SSE2", None)
                .define("OPUS_X86_MAY_HAVE_SSE4_1", None)
                .define("OPUS_X86_MAY_HAVE_AVX2", None);
        }
    };
    // MSVC accepts these intrinsics directly. clang-cl (including cargo-xwin)
    // needs the same per-file target feature as clang, even on an MSVC target.
    if !sse41.is_empty() {
        let mut b = cc::Build::new();
        setup(&mut b);
        if msvc && !b.get_compiler().is_like_clang_cl() {
            common.extend(sse41);
        } else {
            b.flag("-msse4.1").files(&sse41).compile("larp_opus_sse41");
        }
    }
    if !avx2.is_empty() {
        let mut b = cc::Build::new();
        setup(&mut b);
        if msvc {
            // Only the dispatched decoder kernels and upstream AVX2 files.
            // /O2 already enables /Oi and /Ot. Preserve the reference
            // transform's rounding while allowing explicit FMA intrinsics.
            b.flag("/arch:AVX2");
            if b.get_compiler().is_like_clang_cl() {
                b.flag("/clang:-ffp-contract=off");
            } else {
                b.flag("/fp:precise");
            }
        } else {
            b.flag("-mavx2").flag("-mfma").flag("-mavx").flag("-ffp-contract=off");
        }
        b.files(&avx2).compile("larp_opus_avx2");
    }
    let mut b = cc::Build::new();
    setup(&mut b);
    b.files(&common).compile("larp_opus");
}

/// Keep the generated translation units in OUT_DIR, leaving the reference
/// sources untouched. Index 4 is the AVX2 + FMA slot in x86_celt_map.c.
fn add_decoder_dispatch(common: &mut Vec<PathBuf>, avx2: &mut Vec<PathBuf>) {
    // libopus 1.5.2 passes its runtime architecture to the inverse MDCT,
    // but ships no x86 dispatch for it. Build a private transform pair.
    // Give *all* its external symbols distinct names so no baseline call
    // can accidentally resolve to the AVX2 object, in either link order.
    let out = PathBuf::from(std::env::var_os("OUT_DIR").unwrap());
    let dispatch = out.join("mdct_dispatch.c");
    std::fs::write(
        &dispatch,
        r#"
#define clt_mdct_backward_c larp_mdct_base
#include "celt/mdct.c"
#undef clt_mdct_backward_c
#define ARGS const mdct_lookup *l, kiss_fft_scalar *in, kiss_fft_scalar *out, \
             const opus_val16 *window, int overlap, int shift, int stride, int arch
void larp_mdct_avx2(ARGS);
void clt_mdct_backward_c(ARGS) {
    if (arch == 4)
        larp_mdct_avx2(l, in, out, window, overlap, shift, stride, arch);
    else
        larp_mdct_base(l, in, out, window, overlap, shift, stride, arch);
}
"#,
    )
    .unwrap();
    common.retain(|src| !src.ends_with("celt/mdct.c"));
    common.push(dispatch);

    let transform = out.join("mdct_avx2.c");
    std::fs::write(
        &transform,
        r#"
#define clt_mdct_backward_c larp_mdct_avx2
#define clt_mdct_forward_c larp_mdct_forward_avx2
#define opus_fft_impl larp_fft_impl_avx2
#define opus_fft_c larp_fft_avx2
#define opus_ifft_c larp_ifft_avx2
#include "celt/kiss_fft.c"
#include "celt/mdct.c"
"#,
    )
    .unwrap();
    avx2.push(transform);

    // The upstream probe checks AVX2 and FMA but omits OSXSAVE and
    // XCR0. Downgrade to SSE4.1 when the OS cannot preserve YMM state.
    let probe = out.join("cpu_probe.c");
    std::fs::write(
        &probe,
        r#"
#define opus_select_arch larp_cpu_arch
#include "celt/x86/x86cpu.c"
#undef opus_select_arch
int opus_select_arch(void) {
    int arch = larp_cpu_arch();
    if (arch == 4) {
        int regs[4];
        __cpuid(regs, 1);
        if (!(regs[2] & (1 << 27)) || (_xgetbv(0) & 6) != 6)
            return 3;
    }
    return arch;
}
"#,
    )
    .unwrap();
    common.retain(|src| !src.ends_with("celt/x86/x86cpu.c"));
    common.push(probe);
}

/// Generate guarded entries in the baseline objects. Only private, prefixed
/// kernels live in the AVX2 archive. Use the reference declarations verbatim
/// so the two sides cannot silently disagree about the calling convention.
fn add_audio_dispatch(root: &Path, common: &mut [PathBuf], avx2: &mut Vec<PathBuf>) {
    let out = PathBuf::from(std::env::var_os("OUT_DIR").unwrap());
    for (file, name, args) in [
        ("silk/decode_core.c", "silk_decode_core", "psDec, psDecCtrl, xq, pulses, arch"),
        ("silk/resampler_private_up2_HQ.c", "silk_resampler_private_up2_HQ", "S, out, in, len"),
        ("silk/resampler_private_IIR_FIR.c", "silk_resampler_private_IIR_FIR", "SS, out, in, inLen"),
        ("celt/vq.c", "exp_rotation", "X, len, dir, stride, K, spread"),
        ("celt/celt_decoder.c", "deemphasis", "in, pcm, N, C, downsample, coef, mem, accum"),
    ] {
        let src = std::fs::read_to_string(root.join(file)).unwrap().replace("\r\n", "\n");
        let start = src.find(&format!("void {name}(")).unwrap();
        let body = start + src[start..].find("\n{").unwrap() + 2;
        // Top-level closing braces are at column zero in the reference sources.
        let end = body + src[body..].find("\n}").unwrap() + 2;
        let symbol = format!("larp_avx2_{name}");
        let declaration = src[start..body - 2].replacen(name, &symbol, 1);
        let dispatch = format!(
            "{}\n    extern int larp_opus_use_avx2(void);\n    extern {declaration};\n\
             \x20   if (larp_opus_use_avx2()) {{ {symbol}({args}); return; }}{}",
            &src[..body], &src[body..]
        );
        let baseline = out.join(format!("{name}_dispatch.c"));
        std::fs::write(&baseline, dispatch).unwrap();
        *common.iter_mut().find(|p| p.ends_with(file)).unwrap() = baseline;

        // Include the private helpers used by this kernel, excluding other
        // exported functions and the original kernel's static qualifier.
        let mut prefix = match name {
            "deemphasis" => {
                let includes = src.split_once("#define PLC_PITCH_LAG_MAX").unwrap().0;
                let helper = src.find("static void deemphasis_stereo_simple(").unwrap();
                let limit = src[helper..].find("\n#endif").unwrap() + helper;
                format!("{includes}\n{}\n", &src[helper..limit])
            }
            "silk_resampler_private_IIR_FIR" => {
                // Call the equally guarded upsampler directly from this object.
                let scalar = "for( index_Q16 = 0; index_Q16 < max_index_Q16;";
                assert!(src[..start].contains(scalar));
                let fir = src[..start].replace(scalar, FIR_LOOP);
                let wideband = include_str!("src/silk_fir_avx2.h");
                format!("#define silk_resampler_private_up2_HQ larp_avx2_silk_resampler_private_up2_HQ\n{wideband}\n{fir}")
            }
            _ => src[..start].to_owned(),
        };
        prefix.push_str(&declaration);
        prefix.push_str(&src[body - 2..end]);
        prefix.push('\n');
        let fast = out.join(format!("{name}_avx2.c"));
        std::fs::write(&fast, prefix).unwrap();
        avx2.push(fast);
    }
}

// Opus 1.5.2 has twelve phases of eight signed taps. Compute eight outputs
// in four pairs, with one dot product per 128-bit lane. The upper half of
// each filter is the reversed complementary phase. Keep the reference tail
// and Q15 rounding, including for negative half steps.
const FIR_LOOP: &str = r#"
#if RESAMPLER_ORDER_FIR_12 != 8
#error Unexpected SILK filter width
#endif
    // 16 -> 48 kHz and 8 -> 24 kHz, in whole groups of eight input samples.
    if (index_increment_Q16 == 43691 && max_index_Q16 <= (320 << 16)
        && (max_index_Q16 & ((16 << 16) - 1)) == 0)
        return larp_fir_3x(out, buf, max_index_Q16 >> 16);

    for (index_Q16 = 0; index_Q16 + 7 * index_increment_Q16 < max_index_Q16;
         index_Q16 += 8 * index_increment_Q16) {
        __m256i dots[4], sums;
        __m128i packed;
        int pair;
        for (pair = 0; pair < 4; ++pair) {
            int a = index_Q16 + 2 * pair * index_increment_Q16;
            int b = a + index_increment_Q16;
            int pa = ((a & 65535) * 12) >> 16;
            int pb = ((b & 65535) * 12) >> 16;
            __m128i ca = _mm_unpacklo_epi64(
                _mm_loadl_epi64((const __m128i *)silk_resampler_frac_FIR_12[pa]),
                _mm_shufflelo_epi16(_mm_loadl_epi64((const __m128i *)silk_resampler_frac_FIR_12[11-pa]), 0x1b));
            __m128i cb = _mm_unpacklo_epi64(
                _mm_loadl_epi64((const __m128i *)silk_resampler_frac_FIR_12[pb]),
                _mm_shufflelo_epi16(_mm_loadl_epi64((const __m128i *)silk_resampler_frac_FIR_12[11-pb]), 0x1b));
            __m128i xa = _mm_loadu_si128((const __m128i *)(buf + (a >> 16)));
            __m128i xb = _mm_loadu_si128((const __m128i *)(buf + (b >> 16)));
            dots[pair] = _mm256_madd_epi16(_mm256_set_m128i(xb, xa), _mm256_set_m128i(cb, ca));
        }
        sums = _mm256_hadd_epi32(_mm256_hadd_epi32(dots[0], dots[1]), _mm256_hadd_epi32(dots[2], dots[3]));
        sums = _mm256_srai_epi32(_mm256_add_epi32(sums, _mm256_set1_epi32(16384)), 15);
        packed = _mm_packs_epi32(_mm256_castsi256_si128(sums), _mm256_extracti128_si256(sums, 1));
        _mm_storeu_si128((__m128i *)out, _mm_unpacklo_epi16(packed, _mm_srli_si128(packed, 8)));
        out += 8;
    }
    for( ; index_Q16 < max_index_Q16;"#;
