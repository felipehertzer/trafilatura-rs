//! The fork's tests/deduplication_tests.py: text hashes, the cache of texts seen and duplicate
//! removal.
//!
//! Python-only mechanics and what stands for them here:
//! - the module global `LRU_TEST` reassigned by a test is `replace_shared_cache`; the tests that
//!   touch the shared cache hold `SHARED` (Rust runs tests side by side), and put the cache back
//!   and empty it afterwards, as the fork's autouse fixture does.
//! - `LRUCache` given as `deduplicate` / `options.dedup` is `Args::dedup_cache` / `Options::dedup_cache`.
//! - pickling and copying a cache is `clone`: the content comes along, the copy is a cache of its
//!   own; a negative maxsize does not exist (`usize`), 0 is refused.
//! - `bool(LRUCache())` (an empty cache keeps deduplication on) is `Args::options()` with a cache.
//! - `Simhash(existing_hash=True)` (a bool) has no Rust counterpart.

mod common;

use std::sync::{Arc, LazyLock, Mutex, MutexGuard};

use trafilatura::deduplication::{
    LruCache, Simhash, content_fingerprint, duplicate_test, generate_bow_hash, hash_filename, replace_shared_cache,
    sample_tokens,
};
use trafilatura::htmlprocessing::process_node;
use trafilatura::settings::Options;
use trafilatura::tree::{Dom, Node};
use trafilatura::{Args, reset_caches};

static SHARED: LazyLock<Mutex<()>> = LazyLock::new(|| Mutex::new(()));

/// The shared cache held by one test: put back and emptied when it ends.
struct Shared {
    original: Option<Arc<LruCache>>,
    _guard: MutexGuard<'static, ()>,
}

impl Shared {
    fn hold() -> Shared {
        Shared { original: None, _guard: SHARED.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) }
    }

    fn replace(&mut self, cache: LruCache) {
        let previous = replace_shared_cache(cache);
        self.original.get_or_insert(previous);
    }
}

impl Drop for Shared {
    fn drop(&mut self) {
        if let Some(original) = self.original.take() {
            replace_shared_cache(Arc::try_unwrap(original).unwrap_or_else(|shared| (*shared).clone()));
        }
        reset_caches();
    }
}

fn extract(html: &str, deduplicate: bool) -> Option<String> {
    common::extract(html, |args| args.deduplicate = deduplicate)
}

fn extract_cached(html: &str, cache: &Arc<LruCache>) -> Option<String> {
    common::extract(html, |args| args.dedup_cache = Some(cache.clone()))
}

#[test]
fn test_hashes() {
    let content = "abcde ijk l, ".repeat(10);
    assert_eq!(content_fingerprint(&content), "528497a1d07b66d6");
    assert_eq!(hash_filename(&content), "42LNugG3Sc95646i");
    assert_eq!(content_fingerprint("Hello world! This is a test string with some numbers 123."), "5efdce9f2b554683");
    assert_eq!(content_fingerprint("这是一个测试。我们在测试中文。"), "ff377edee6edfb78");
    // its clauses were dropped before (fingerprint 24979dc6c8a26a5); now they are hashed
    assert_eq!(content_fingerprint("Hello世界。This is混合文本!"), "72ca767e6c8a85b7");
}

#[test]
fn test_simhash() {
    let hashes: Vec<Simhash> = [
        "This is like putting lipstick on a pig.",
        "This is just like putting lipstick on a pig.",
        "Putting lipstick on a pig is what this is about.",
        "The words are completely different but let's see.",
    ]
    .iter()
    .map(|text| Simhash::new(text, 64))
    .collect();
    let sims: Vec<f64> = hashes.iter().map(|hash| hashes[0].similarity(hash)).collect();
    assert_eq!(sims[0], 1.0);
    assert_eq!(sims.iter().copied().fold(f64::INFINITY, f64::min), sims[3]);
    // sanity checks
    assert_eq!(Simhash::with_existing("", 64, &hashes[0].to_hex()).hash, hashes[0].hash);
    assert_eq!(u128::from_str_radix(&hashes[0].to_hex(), 16).unwrap(), hashes[0].hash);
    // re-hashed
    assert_eq!(Simhash::with_existing("", 64, "aghj").hash, 18446744073709551615);
    assert_eq!(Simhash::with_existing("", 64, "18446744073709551615").hash, 18446744073709551615);
    assert_ne!(Simhash::with_existing("", 64, "18446744073709551616").hash, 18446744073709551616);
    assert_eq!(Simhash::with_existing_number("", 64, 123).hash, 123);
    assert_eq!(Simhash::with_existing_number("", 64, 18446744073709551615).hash, 18446744073709551615);
    assert_ne!(Simhash::with_existing_number("", 64, 1 << 64).hash, 1 << 64);
    assert_ne!(Simhash::with_existing_number("", 64, -1).hash as i128, -1);
    assert_eq!(Simhash::new("", 64).hash, Simhash::new("", 64).hash);
    // similarity
    assert_eq!(Simhash::new("abcde", 64).similarity(&Simhash::new("abcde", 64)), 1.0);
    assert_ne!(Simhash::new("abcde", 64).similarity(&Simhash::new("abcde", 2)), 1.0);
    assert!(Simhash::new("abcde", 64).similarity(&Simhash::new("fghij", 64)) < 0.6);
    assert_eq!(Simhash::new(&"abcde ".repeat(100), 64).similarity(&Simhash::new("abcde", 64)), 1.0);
}

/// A body holding a paragraph: both have the same text for duplicate_test.
fn make_pair(dom: &mut Dom, text: &str) -> (Node, Node) {
    let body = dom.element("body");
    let element = dom.sub_element(body, "p");
    dom.set_text(element, Some(text.to_owned()));
    (body, element)
}

#[test]
fn test_lrucache() {
    let mut shared = Shared::hold();
    shared.replace(LruCache::new(2).unwrap());
    let options = Options::default();
    let mut dom = Dom::new();
    let test = |dom: &Dom, element: Node| duplicate_test(dom, element, &options);
    let (my_body, my_element) = make_pair(&mut dom, &"AAAA BBBB ".repeat(13));
    let found: Vec<bool> = [my_element, my_element, my_body, my_element].iter().map(|e| test(&dom, *e)).collect();
    assert_eq!(found, [false, false, false, true]);
    let (other_body, other_element) = make_pair(&mut dom, &"CCCC DDDD ".repeat(11));
    let found: Vec<bool> =
        [other_body, other_element, other_body, other_element].iter().map(|e| test(&dom, *e)).collect();
    assert_eq!(found, [false, false, false, true]);
    let (yet_another_body, yet_another_element) = make_pair(&mut dom, &"EEEE FFFF ".repeat(13));
    assert_eq!((0..3).map(|_| test(&dom, yet_another_body)).collect::<Vec<_>>(), [false; 3]);
    // 2 elements in cache, original element has been cleared?
    assert!(test(&dom, other_element));
    assert!(test(&dom, yet_another_element));
    assert!(!test(&dom, my_element));
    // clear the cache
    trafilatura::deduplication::shared_cache().clear();
    assert!(!test(&dom, other_element));
}

#[test]
fn test_dedup() {
    let mut shared = Shared::hold();
    let doc = format!("<html><body>{}</body></html>", "<p>abc</p>".repeat(50));
    shared.replace(LruCache::new(2).unwrap());
    for _ in 0..3 {
        assert!(extract(&doc, true).is_some());
    }
    assert!(extract(&doc, true).is_none());
    // paragraph level
    shared.replace(LruCache::new(2).unwrap());
    let mut dom = Dom::new();
    let my_p = dom.element("p");
    dom.set_text(my_p, Some("abc".repeat(50)));
    let options = Options { dedup: true, ..Options::default() };
    for _ in 0..3 {
        assert!(process_node(&mut dom, my_p, &options).is_some());
    }
    assert!(process_node(&mut dom, my_p, &options).is_none());
}

#[test]
fn test_dedup_reset_caches() {
    let _shared = Shared::hold();
    reset_caches();
    let doc = format!("<html><body>{}</body></html>", "<p>abc</p>".repeat(50));
    let results: Vec<Option<String>> = (0..6).map(|_| extract(&doc, true)).collect();
    assert!(results[0].is_some());
    assert!(results[5].is_none());
    reset_caches();
    assert!(extract(&doc, true).is_some());
}

#[test]
fn test_dedup_wrapper_div() {
    let _shared = Shared::hold();
    for (id, params) in common::cases("deduplication_tests", "test_dedup_wrapper_div") {
        let p = format!("<p>{}</p>", "A paragraph which only occurs once in the document. ".repeat(4));
        let body = common::string(&params["body"]).replace("{p}", &p);
        let doc = format!("<html><body><article>{body}</article></body></html>");
        assert_eq!(extract(&doc, true), extract(&doc, false), "{id}");
        reset_caches();
    }
}

#[test]
fn test_lrucache_api() {
    assert!(LruCache::new(0).is_err());
    let original = LruCache::new(8).unwrap();
    original.increment("a");
    let cache = original.clone();
    assert_eq!(cache.maxsize(), 8);
    assert_eq!(cache.get("a"), 1); // contents survive
    assert_eq!(cache.increment("a"), 1);
    assert_eq!(original.get("a"), 1); // the copy is a cache of its own
    // an empty cache as dedup option keeps dedup on
    let args = Args { dedup_cache: Some(Arc::new(LruCache::new(2).unwrap())), ..Args::default() };
    assert!(args.options().dedup);

    let lru = LruCache::new(2).unwrap();
    assert_eq!(lru.get("a"), -1);
    lru.put("a", 1);
    assert_eq!(lru.get("a"), 1);
    lru.put("b", 2);
    // touching "a" makes "b" the eviction candidate
    assert_eq!(lru.get("a"), 1);
    lru.put("c", 3);
    assert_eq!(lru.get("b"), -1);
    assert_eq!(lru.get("a"), 1);
    assert_eq!(lru.get("c"), 3);
    // put on an existing key updates value and recency
    lru.put("a", 10);
    lru.put("d", 4);
    assert_eq!(lru.get("c"), -1);
    assert_eq!(lru.get("a"), 10);
    lru.clear();
    assert!(lru.is_empty());

    // increment matches the get + put composition and returns the previous count
    let lru = LruCache::new(2).unwrap();
    assert_eq!(lru.increment("x"), -1);
    assert_eq!(lru.increment("x"), 1);
    assert_eq!(lru.get("x"), 2);
    lru.increment("y");
    lru.increment("z");
    assert_eq!(lru.get("x"), -1); // evicted as oldest
}

#[test]
fn test_simhash_validate_pins() {
    let reference = Simhash::new("abcde", 64);
    // negative integers are rejected and trigger re-hashing
    assert_eq!(Simhash::with_existing_number("abcde", 64, -(10i128.pow(18))).hash, reference.hash);
    // existing_hash="0" is deliberately re-hashed (kept for backward compatibility)
    assert_eq!(Simhash::with_existing("", 64, "0").hash, 18446744073709551615);
    // non-decimal Unicode digits fall through to re-hashing
    assert_eq!(Simhash::with_existing("abcde", 64, &"¹".repeat(18)).hash, reference.hash);
    // hex strings outside the 64-bit hash range are rejected and re-hashed
    assert_eq!(Simhash::with_existing("abcde", 64, "-ff").hash, reference.hash);
    assert_eq!(Simhash::with_existing("abcde", 64, &"f".repeat(17)).hash, reference.hash);
    // small hex values as produced by to_hex() still round-trip
    assert_eq!(Simhash::with_existing("", 64, "ff").hash, 255);
}

#[test]
fn test_duplicate_test_boundaries() {
    let options =
        Options { dedup: true, dedup_cache: Some(Arc::new(LruCache::new(1024).unwrap())), ..Options::default() };
    let mut dom = Dom::new();
    let at_limit = dom.element("p");
    dom.set_text(at_limit, Some("x".repeat(options.min_duplcheck_size)));
    assert_eq!((0..6).map(|_| duplicate_test(&dom, at_limit, &options)).collect::<Vec<_>>(), [false; 6]);
    let above_limit = dom.element("p");
    dom.set_text(above_limit, Some("x".repeat(options.min_duplcheck_size + 1)));
    // max_repetitions=2: flagged once the previous count exceeds it
    assert_eq!(
        (0..6).map(|_| duplicate_test(&dom, above_limit, &options)).collect::<Vec<_>>(),
        [false, false, false, true, true, true]
    );
}

#[test]
fn test_stories_in_unspaced_scripts_hash_by_their_text() {
    let share = "分享 Share ";
    let story_a = format!(
        "{share}【本報訊】端午佳節之際，中國著名旅遊景點、列入「世界文化遺產」的福建省廈門鼓浪嶼，遭央視曝光。對此，廈門市回應。"
    );
    let story_b =
        format!("{share}【本報訊】康樂及文化事務署弘揚中華文化辦公室策劃的首屆「中華文化節」，在沙田舉辦嘉年華。");
    assert_ne!(generate_bow_hash(&story_a, 24), generate_bow_hash(&story_b, 24));
    assert!(sample_tokens(&story_a, 64).iter().any(|token| token == "端午佳節之際"));
    // Latin text keeps its tokens, so existing fingerprints are unchanged
    let english = "Brisbane's council (finally) approved the U.S.-style plan: rents rise again.";
    assert_eq!(sample_tokens(english, 64), ["council", "finally", "approved", "the", "plan", "rents", "rise", "again"]);
    let japanese = "東京都は２１日、新しい計画を発表した。市民の反応は様々だ。";
    assert_eq!(sample_tokens(japanese, 64), ["東京都は２１日", "新しい計画を発表した", "市民の反応は様々だ"]);
}

#[test]
fn test_sample_tokens() {
    let tokens = sample_tokens("Hello world! This is a test string with some numbers 123.", 64);
    for word in ["Hello", "world", "123"] {
        assert!(tokens.iter().any(|token| token == word), "{word}");
    }
    // Chinese punctuation: fallback path
    assert_eq!(sample_tokens("这是一个测试。我们在测试中文。", 64), ["这是一个测试", "我们在测试中文"]);
    // mixed text: a token in a script written without spaces is split on its punctuation
    assert_eq!(sample_tokens("Hello世界。This is混合文本!", 64), ["Hello世界", "This", "is混合文本"]);
    assert!(sample_tokens("", 64).is_empty());
    assert!(sample_tokens("!!! ... ???", 64).is_empty());
    assert!(sample_tokens("。、！", 64).is_empty());
    // many short tokens force the length threshold down
    assert_eq!(sample_tokens(&"ab ".repeat(40), 64), vec!["ab"; 40]);
    // enough long tokens keep the strict threshold: short ones are dropped
    let words: Vec<String> = (0..40).map(|i| format!("token{i}")).collect();
    let tokens = sample_tokens(&format!("{} ab cd", words.join(" ")), 64);
    assert!(!tokens.iter().any(|token| token == "ab"));
    assert_eq!(tokens.len(), 40);
    // words with combining marks, see issue #1055
    assert_eq!(sample_tokens("ประเทศไทย สวยงาม", 64), ["ประเทศไทย", "สวยงาม"]);
    assert_eq!(sample_tokens("தமிழ் மொழி", 64), ["தமிழ்", "மொழி"]);
    assert_eq!(sample_tokens("भारत देश", 64), ["भारत", "देश"]);
    assert_eq!(sample_tokens("cafe\u{301} nai\u{308}ve", 64), ["cafe\u{301}", "nai\u{308}ve"]);
    assert_eq!(sample_tokens("\u{301}\u{308} ab", 64), ["ab"]);
}

#[test]
fn test_fingerprint_combining_marks() {
    let thai = content_fingerprint("ประเทศไทยเป็นประเทศที่สวยงาม มีวัดและชายหาดมากมาย");
    let other = content_fingerprint("วันนี้อากาศดีมาก เราจะไปเดินเล่นที่สวนสาธารณะ");
    assert_ne!(thai, other);
    assert!(thai != "ffffffffffffffff" && other != "ffffffffffffffff");
    let tamil = content_fingerprint("தமிழ் ஒரு பழமையான மொழி");
    assert_ne!(tamil, content_fingerprint("இன்று வானிலை நன்றாக உள்ளது"));
    let hindi = content_fingerprint("भारत एक विशाल देश है जिसकी संस्कृति प्राचीन है");
    assert_ne!(hindi, content_fingerprint("आज मौसम अच्छा है हम पार्क में घूमने जाएँगे"));
    assert_ne!(hindi, "ffffffffffffffff");
    let decomposed = "cafe\u{301} re\u{301}sume\u{301} nai\u{308}ve";
    assert_ne!(content_fingerprint(decomposed), content_fingerprint("cafe\u{301} sold out"));
}

#[test]
fn test_generate_bow_hash() {
    assert_eq!(generate_bow_hash("Hello world this is a test", 12).len(), 12);
    assert_eq!(generate_bow_hash("", 24).len(), 24);
    assert_eq!(generate_bow_hash("", 24), generate_bow_hash("   ", 24));
}

#[test]
fn test_dedup_cache_option() {
    let _shared = Shared::hold();
    let doc = format!("<html><body>{}</body></html>", "<p>abc</p>".repeat(50));
    // fresh cache per call: deterministic, repeated extractions all succeed
    let results: Vec<Option<String>> =
        (0..6).map(|_| extract_cached(&doc, &Arc::new(LruCache::new(1024).unwrap()))).collect();
    assert!(results.iter().all(Option::is_some));
    assert!(results.windows(2).all(|pair| pair[0] == pair[1]));
    // shared cache across calls: accumulation triggers deduplication
    let shared = Arc::new(LruCache::new(1024).unwrap());
    let results: Vec<Option<String>> = (0..6).map(|_| extract_cached(&doc, &shared)).collect();
    assert!(results[0].is_some());
    assert!(results[5].is_none());
    // the global cache is untouched by scoped runs
    assert!(extract(&doc, true).is_some());
}

#[test]
fn test_dedup_counted_once_per_extraction() {
    for (id, params) in common::cases("deduplication_tests", "test_dedup_counted_once_per_extraction") {
        let a = "A paragraph which is long enough to be checked for duplicates and appears on every page. ".repeat(2);
        let b = "Another distinct paragraph that is unique to this page and is also quite long enough for checks.";
        let body = common::string(&params["body"]).replace("{a}", &a).replace("{b}", b);
        let doc = format!("<html><body><article>{body}</article></body></html>");
        let lru = Arc::new(LruCache::new(128).unwrap());
        let found: Vec<bool> = (0..4).map(|_| extract_cached(&doc, &lru).is_some()).collect();
        assert_eq!(found, [true, true, true, false], "{id}");
        // the repeated text counts once per extraction
        assert_eq!(lru.get(&a.split_whitespace().collect::<Vec<_>>().join(" ")), 4, "{id}");
    }
}

#[test]
fn test_lrucache_threads() {
    // increments on shared keys from several threads lose no count; the fork shortens the thread
    // switch interval so that a missing lock shows, threads run in parallel here
    let lru = LruCache::new(8).unwrap();
    let (keys, threads, rounds) = (["a", "b", "c"], 8, 300);
    let barrier = std::sync::Barrier::new(threads);
    std::thread::scope(|scope| {
        for _ in 0..threads {
            scope.spawn(|| {
                barrier.wait();
                for _ in 0..rounds {
                    for key in keys {
                        lru.increment(key);
                    }
                }
            });
        }
    });
    assert_eq!(keys.map(|key| lru.get(key)), [(threads * rounds) as i64; 3]);
}
