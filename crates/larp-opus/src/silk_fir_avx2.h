// Included only in the runtime-dispatched SILK AVX2 translation unit.
#include <immintrin.h>
#include "resampler_private.h"

static OPUS_INLINE __m256i larp_taps(int phase)
{
    const __m128i left = _mm_loadl_epi64((const __m128i *)silk_resampler_frac_FIR_12[phase]);
    const __m128i right = _mm_loadl_epi64((const __m128i *)silk_resampler_frac_FIR_12[11 - phase]);
    return _mm256_broadcastsi128_si256(_mm_unpacklo_epi64(left, _mm_shufflelo_epi16(right, 0x1b)));
}

static OPUS_INLINE __m256i larp_fir_sum(__m256i a, __m256i b, __m256i c, __m256i d)
{
    const __m256i sums = _mm256_hadd_epi32(_mm256_hadd_epi32(a, b), _mm256_hadd_epi32(c, d));
    return _mm256_srai_epi32(_mm256_add_epi32(sums, _mm256_set1_epi32(16384)), 15);
}

// The 2x IIR leaves a step of ceil(2 * 65536 / 3) = 43691.
// At output i the Q16 error is i/3 units, below 160 for a 480-sample
// batch. This cannot cross the next 1/12 phase boundary (65536/12).
// The phase sequence is therefore exactly 0,8,4 at offsets 0,0,1
// repeated every two input words. Each high lane starts eight words
// later, producing the same phases twelve outputs ahead.
static OPUS_INLINE opus_int16 *larp_fir_3x(opus_int16 *out, const opus_int16 *buf, int words)
{
    const __m256i p0 = larp_taps(0), p8 = larp_taps(8), p4 = larp_taps(4);
    for (; words > 0; words -= 16, buf += 16, out += 24) {
        // The last load ends at word 22, within the eight history words
        // plus the sixteen new words supplied by the reference resampler.
#define DOT(offset, taps) _mm256_madd_epi16(_mm256_loadu_si256((const __m256i *)(buf + (offset))), (taps))
        const __m256i a = larp_fir_sum(DOT(0, p0), DOT(0, p8), DOT(1, p4), DOT(2, p0));
        const __m256i b = larp_fir_sum(DOT(2, p8), DOT(3, p4), DOT(4, p0), DOT(4, p8));
        const __m256i c = larp_fir_sum(DOT(5, p4), DOT(6, p0), DOT(6, p8), DOT(7, p4));
#undef DOT
        const __m256i ab = _mm256_packs_epi32(a, b);
        const __m128i tail = _mm_packs_epi32(_mm256_castsi256_si128(c), _mm256_extracti128_si256(c, 1));
        _mm_storeu_si128((__m128i *)out, _mm256_castsi256_si128(ab));
        _mm_storel_epi64((__m128i *)(out + 8), tail);
        _mm_storeu_si128((__m128i *)(out + 12), _mm256_extracti128_si256(ab, 1));
        _mm_storel_epi64((__m128i *)(out + 20), _mm_srli_si128(tail, 8));
    }
    return out;
}
