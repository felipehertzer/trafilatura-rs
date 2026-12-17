//! The fork's tests/realworld_tests.py: extraction and metadata on the cached real pages.
//!
//! The assertions of `test_extract` and `test_pages` are the fork's, one for one. Python-only
//! mechanics and what stands for them here:
//! - `assert "..."` on a bare string in `test_extract` always holds; it stays as a comment.
//! - `metadata is not None` after `extract_metadata`: a document always comes back here.
//! - the cases parametrized by page and mode (`test_no_repeated_segments_eval`,
//!   `test_chunk_order_eval`): one test per check going through every case, the failures listed
//!   together; a strict xfail case is one of `KNOWN_REPEATED_EVAL` or `KNOWN_INVERTED_EVAL`,
//!   which must still fail, and a strict xfail test (`test_short_post_against_sidebar`) a
//!   `should_panic` test.
//! - `functools.cache` on the outputs: each mode's outputs computed once, on four threads.

mod common;

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::Path;
use std::sync::{LazyLock, OnceLock};

use common::eval::{HERE, canonical, load_evaldata, norm, read_document, run_runner};
use common::{cases, field};
use serde_json::{Value, json};
use trafilatura::pattern::Pattern;
use trafilatura::settings::Format;
use trafilatura::tree::Dom;
use trafilatura::utils::{normalize_unicode, split_lines, trim};
use trafilatura::{MetadataOptions, extract_metadata};

const FILE: &str = "realworld_tests";

/// The fork's load_mock_page_meta: the cached page of a URL, its raw bytes; the extraction
/// detects the encoding.
fn page(url: &str) -> Vec<u8> {
    let name = MOCK_PAGES.iter().find(|(known, _)| *known == url).map(|(_, name)| *name).expect("a mock page");
    read_document(Path::new(HERE), name).expect("the page")
}

/// The fork's load_mock_page: the extraction of the cached page, as XML or text.
fn load_with(url: &str, xmloutput: bool, formatting: bool, links: bool) -> String {
    common::extract_bytes(&page(url), |args| {
        args.url = Some(url.to_owned());
        args.record_id = Some("0000".to_owned());
        args.fast = false;
        args.output_format = if xmloutput { Format::Xml } else { Format::Txt };
        args.include_formatting = Some(formatting);
        args.include_links = links;
    })
    .unwrap_or_else(|| panic!("no result for {url}"))
}

fn load(url: &str, xmloutput: bool, formatting: bool) -> String {
    load_with(url, xmloutput, formatting, false)
}

/// Whether a text field holds `needle`, or a list field holds it as an item.
fn holds(value: &Value, needle: &str) -> bool {
    match value {
        Value::String(text) => text.contains(needle),
        Value::Array(items) => items.iter().any(|item| item.as_str() == Some(needle)),
        _ => false,
    }
}

static LINK_TARGET: LazyLock<Pattern> = LazyLock::new(|| Pattern::compiled(r"\]\([^)]*\)"));
static WORD: LazyLock<Pattern> = LazyLock::new(|| Pattern::compiled(r"\w+"));

/// Word 10-grams within each line, Markdown link targets and soft hyphens left out.
fn ngrams(text: &str) -> HashMap<Vec<String>, usize> {
    let lowered = text.replace('\u{ad}', "").to_lowercase();
    let text = LINK_TARGET.replace_all(&lowered, "]");
    let mut grams = HashMap::new();
    for line in split_lines(&text) {
        let tokens: Vec<String> =
            WORD.find_all(line).into_iter().map(|(start, end)| line[start..end].to_owned()).collect();
        for window in tokens.windows(10) {
            *grams.entry(window.to_vec()).or_insert(0) += 1;
        }
    }
    grams
}

/// The page's text without scripts and styles, its spaces collapsed, in NFC as the output is.
fn source_text(html: &[u8]) -> String {
    let mut dom = Dom::new();
    let tree =
        trafilatura::parse::load_html(&mut dom, &trafilatura::decoding::decode_file(html, None)).expect("a page");
    dom.strip_elements(tree, |tag| tag == "script" || tag == "style", false);
    normalize_unicode(&trim(&dom.itertext(tree).join(" ")))
}

/// N-grams output more often than they appear in the source n-grams, three at most.
fn repeated(output: &str, source: &HashMap<Vec<String>, usize>) -> Vec<String> {
    let mut grams: Vec<String> = ngrams(output)
        .into_iter()
        .filter(|(gram, count)| source.get(gram).is_some_and(|seen| 0 < *seen && seen < count))
        .map(|(gram, _)| gram.join(" "))
        .collect();
    grams.sort();
    grams.truncate(3);
    grams
}

/// The `with` chunks of each evaluation page, by file.
static EVAL_CHUNKS: LazyLock<BTreeMap<String, Vec<String>>> = LazyLock::new(|| {
    load_evaldata(Path::new(HERE))
        .expect("the annotations")
        .values()
        .map(|item| {
            let chunks = item["with"].as_array().unwrap().iter().map(|chunk| chunk.as_str().unwrap().to_owned());
            (item["file"].as_str().unwrap().to_owned(), chunks.collect())
        })
        .collect()
});
/// The evaluation pages and the cached pages above.
static EVAL_PAGES: LazyLock<BTreeSet<String>> = LazyLock::new(|| {
    EVAL_CHUNKS.keys().cloned().chain(MOCK_PAGES.iter().map(|(_, name)| (*name).to_owned())).collect()
});
/// Markdown keeps the extraction's defaults, its comments cause the known failures below.
const EVAL_MODES: [&str; 3] = ["markdown", "fast", "fallback"];
const KNOWN_REPEATED_EVAL: [&str; 2] =
    ["chefkoch.de.mandarinen.html.gz", "piratenpartei-hessen.de.nachbarschaftshilfe.html.gz"];
const KNOWN_INVERTED_EVAL: [&str; 1] = ["houzz.de-Projekte.html.gz"];

fn eval_extract(mode: &str, html: &[u8]) -> Option<String> {
    match mode {
        "markdown" => common::extract_bytes(html, |args| {
            args.output_format = Format::Markdown;
            args.include_formatting = Some(true);
            args.include_links = true;
        }),
        runner => run_runner(runner, html),
    }
}

/// `work` on every evaluation page, on four threads, by file.
fn by_page(work: impl Fn(&[u8]) -> String + Sync) -> BTreeMap<String, String> {
    let pages: Vec<&String> = EVAL_PAGES.iter().collect();
    let chunk = pages.len().div_ceil(4);
    std::thread::scope(|scope| {
        let workers: Vec<_> = pages
            .chunks(chunk)
            .map(|files| {
                let work = &work;
                scope.spawn(move || {
                    files
                        .iter()
                        .map(|file| {
                            let html = read_document(Path::new(HERE), file).expect("the page");
                            ((*file).clone(), work(&html))
                        })
                        .collect::<Vec<_>>()
                })
            })
            .collect();
        workers.into_iter().flat_map(|worker| worker.join().unwrap()).collect()
    })
}

fn eval_source(filename: &str) -> &'static str {
    static SOURCES: OnceLock<BTreeMap<String, String>> = OnceLock::new();
    &SOURCES.get_or_init(|| by_page(source_text))[filename]
}

fn eval_output(filename: &str, mode: &str) -> &'static str {
    static OUTPUTS: [OnceLock<BTreeMap<String, String>>; 3] = [OnceLock::new(), OnceLock::new(), OnceLock::new()];
    let index = EVAL_MODES.iter().position(|known| *known == mode).expect("a mode");
    &OUTPUTS[index].get_or_init(|| by_page(|html| eval_extract(mode, html).unwrap_or_default()))[filename]
}

/// Chunks found once in source and output, listed in output order if it differs from the source
/// order.
fn inverted(chunks: &[String], source: &str, output: &str) -> Vec<String> {
    let (source, output) = (norm(&canonical(source)), norm(&canonical(output)));
    let mut found: Vec<(usize, usize, String)> = chunks
        .iter()
        .map(|chunk| norm(chunk))
        .filter(|chunk| source.matches(chunk.as_str()).count() == 1 && output.matches(chunk.as_str()).count() == 1)
        .map(|chunk| (source.find(&chunk).unwrap(), output.find(&chunk).unwrap(), chunk))
        .collect();
    found.sort();
    let mut in_output = found.clone();
    in_output.sort_by_key(|(_, position, _)| *position);
    if in_output == found {
        return Vec::new();
    }
    in_output.into_iter().map(|(_, _, chunk)| chunk.chars().take(40).collect()).collect()
}

/// Each case's failure, a known case's success as an XPASS, all listed.
fn check_eval(files: &BTreeSet<String>, known: &[&str], check: impl Fn(&str, &str) -> Vec<String>) {
    let mut failures = Vec::new();
    for mode in EVAL_MODES {
        for filename in files {
            let found = check(filename, mode);
            let expected = mode == "markdown" && known.contains(&filename.as_str());
            match (expected, found.is_empty()) {
                (false, false) => failures.push(format!("[{filename}-{mode}]: {found:?}")),
                (true, true) => failures.push(format!("[{filename}-{mode}]: XPASS, a known failure no longer fails")),
                _ => {}
            }
        }
    }
    assert!(failures.is_empty(), "{} failing cases:\n{}", failures.len(), failures.join("\n"));
}

#[test]
fn test_known_eval_failures_exist() {
    assert!(KNOWN_REPEATED_EVAL.iter().chain(&KNOWN_INVERTED_EVAL).all(|file| EVAL_CHUNKS.contains_key(*file)));
}

#[test]
fn test_no_repeated_segments_eval() {
    // text segments must not be output more often than they appear in the source (GH#951)
    check_eval(&EVAL_PAGES, &KNOWN_REPEATED_EVAL, |filename, mode| {
        repeated(eval_output(filename, mode), &ngrams(eval_source(filename)))
    });
}

#[test]
fn test_chunk_order_eval() {
    // annotated main-content chunks keep their page order in the output
    let files: BTreeSet<String> = EVAL_CHUNKS.keys().cloned().collect();
    check_eval(&files, &KNOWN_INVERTED_EVAL, |filename, mode| {
        inverted(&EVAL_CHUNKS[filename], eval_source(filename), eval_output(filename, mode))
    });
}

#[test]
fn test_extract() {
    for (id, params) in cases(FILE, "test_extract") {
        let (xmloutput, formatting) = (params["xmloutput"].as_bool().unwrap(), params["formatting"].as_bool().unwrap());
        eprintln!("{id}");
        extract_cases(xmloutput, formatting);
    }
}

#[test]
fn test_extract_links_formatting() {
    let result = load_with("http://www.pcgamer.com/2012/08/09/skyrim-part-1/", false, true, true);
    assert!(result.contains("In [Skyrim](https://www.pcgamer.com/best-skyrim-mods/), a mage"), "{result}");
    // the source has a trailing space inside the em tag; it must stay outside the markers (valid CommonMark)
    assert!(result.contains("*Legends* don't destroy *houses*,"), "{result}");
}

#[test]
#[should_panic(expected = "A jẹ́ pé àsìkò kò dúró de ẹnìkan.")]
fn test_short_post_against_sidebar() {
    // strict xfail in the fork: the fallback prefers a longer popular-posts snippet over the short post
    let result = load("https://alakoweyoruba.blogspot.com/2019/08/odun-tuntun-wole.html", false, false);
    assert!(result.contains("A jẹ́ pé àsìkò kò dúró de ẹnìkan."), "A jẹ́ pé àsìkò kò dúró de ẹnìkan.");
    assert!(!result.contains("ọ̀bìrìkìtì ni ilé-aiyé nṣe"), "ọ̀bìrìkìtì ni ilé-aiyé nṣe");
}

#[test]
fn test_pages() {
    pages();
}

#[test]
fn test_author_dateline() {
    let url = "https://www.mirror.co.uk/news/world-news/mum-toddler-2-migrant-camp-35001555";
    // meta and JSON-LD author: "Matthew Young in Loon-Plage, France"
    assert_eq!(extract_metadata(page(url), &MetadataOptions::default()).author.as_deref(), Some("Matthew Young"));
}

#[test]
fn test_author_credit_prefixes() {
    let url = "https://www.organicgardener.com.au/grow-your-own-pepitas/";
    // byline block: "Story by" followed by the author's name
    assert_eq!(extract_metadata(page(url), &MetadataOptions::default()).author.as_deref(), Some("Linda Cockburn"));
    let url = "https://www.aol.com/lifestyle/pamela-anderson-finally-found-freedom-160000320.html";
    // byline and JSON-LD author: "Story By Lydia Slater, Photographs by Pamela Hanson"
    assert_eq!(
        extract_metadata(page(url), &MetadataOptions::default()).author.as_deref(),
        Some("Lydia Slater; Pamela Hanson")
    );
}

const MOCK_PAGES: &[(&str, &str)] = &[
    (
        "https://die-partei.net/luebeck/2012/05/31/das-ministerium-fur-club-kultur-informiert/",
        "die-partei.net.luebeck.html",
    ),
    (
        "https://www.bmjv.de/DE/Verbraucherportal/KonsumImAlltag/TransparenzPreisanpassung/TransparenzPreisanpassung_node.html",
        "bmjv.de.konsum.html",
    ),
    ("https://denkanstoos.wordpress.com/2012/04/11/denkanstoos-april-2012/", "denkanstoos.com.2012.html"),
    (
        "https://www.demokratiewebstatt.at/thema/thema-umwelt-und-klima/woher-kommt-die-dicke-luft",
        "demokratiewebstatt.at.luft.html",
    ),
    ("http://www.toralin.de/schmierfett-reparierend-verschlei-y-910.html", "toralin.de.schmierfett.html"),
    ("https://www.ebrosia.de/beringer-zinfandel-rose-stone-cellars-lieblich-suess", "ebrosia.de.zinfandel.html"),
    (
        "https://www.landwirt.com/Precision-Farming-Moderne-Sensortechnik-im-Kuhstall,,4229,,Bericht.html",
        "landwirt.com.sensortechnik.html",
    ),
    ("http://schleifen.ucoz.de/blog/briefe/2010-10-26-18", "schleifen.ucoz.de.briefe.html"),
    ("https://kulu-media.com/meta-outage-hits-facebook-instagram-and-messenger/", "kulu-media.com.meta-outage.html"),
    (
        "https://www.infobae.com/colombia/2026/08/24/terremoto-sacudio-el-bolsillo-de-los-colombianos-el-consumo-cayo-89-tras-el-fuerte-sismo-del-10-de-agosto/",
        "infobae.com.terremoto.html",
    ),
    (
        "https://www.eluniverso.com/noticias/seguridad/kenia-brindara-apoyo-para-repatriar-restos-de-michele-sensi-contugi-y-su-esposa-tras-accidente-de-helicoptero-nota/",
        "eluniverso.com.repatriar.html",
    ),
    (
        "https://www.aljazeera.com/news/2026/6/11/thousands-of-malawians-flee-homes-in-south-africa-amid-xenophobic-threats",
        "aljazeera.com.malawians.html",
    ),
    ("http://www.rs-ingenieure.de/de/hochbau/leistungen/tragwerksplanung", "rs-ingenieure.de.tragwerksplanung.html"),
    (
        "http://www.simplyscience.ch/teens-liesnach-archiv/articles/wie-entsteht-erdoel.html",
        "simplyscience.ch.erdoel.html",
    ),
    ("http://www.shingon-reiki.de/reiki-und-schamanismus/", "shingon-reiki.de.schamanismus.html"),
    ("http://love-hina.ch/news/0409.html", "love-hina.ch.0409.html"),
    (
        "http://www.cdu-fraktion-erfurt.de/inhalte/aktuelles/entwicklung-der-waldorfschule-ermoeglicht/index.html",
        "cdu-fraktion-erfurt.de.waldorfschule.html",
    ),
    ("http://www.wehranlage-horka.de/veranstaltung/887/", "wehranlage-horka.de.887.html"),
    (
        "https://piratenpartei-mv.de/blog/2013/09/12/grundeinkommen-ist-ein-menschenrecht/",
        "piratenpartei-mv.de.grundeinkommen.html",
    ),
    (
        "https://www.rnz.de/nachrichten_artikel,-zz-dpa-Schlaglichter-Frank-Witzel-erhaelt-Deutschen-Buchpreis-2015-_arid,133484.html",
        "rnz.de.witzel.html",
    ),
    (
        "https://www.austria.info/de/aktivitaten/radfahren/radfahren-in-der-weltstadt-salzburg",
        "austria.info.radfahren.html",
    ),
    ("https://www.fairkom.eu/about", "fairkom.eu.about.html"),
    (
        "https://futurezone.at/digital-life/uber-konkurrent-lyft-startet-mit-waymo-robotertaxis-in-usa/400487461",
        "futurezone.at.lyft.html",
    ),
    ("http://www.hundeverein-kreisunna.de/unserverein.html", "hundeverein-kreisunna.de.html"),
    ("https://viehbacher.com/de/steuerrecht", "viehbacher.com.steuerrecht.html"),
    ("http://www.jovelstefan.de/2011/09/11/gefallt-mir/", "jovelstefan.de.gefallt.html"),
    ("https://www.stuttgart.de/item/show/132240/1", "stuttgart.de.html"),
    ("https://www.otto.de/twoforfashion/strohtasche/", "otto.de.twoforfashion.html"),
    ("http://www.womencantalksports.com/top-10-women-talking-sports/", "womencantalksports.com.top10.html"),
    (
        "https://www.luxuryhaven.co/2019/05/nam-nghi-phu-quoc-unbound-collection-by-hyatt-officially-opens.html",
        "luxuryhaven.co.hyatt.html",
    ),
    ("https://www.luxuriousmagazine.com/2019/06/royal-salute-polo-rome/", "luxuriousmagazine.com.polo.html"),
    ("https://www.chip.de/tests/akkuschrauber-werkzeug-co,82197/5", "chip.de.tests.html"),
    (
        "https://www.gruen-digital.de/2015/01/digitalpolitisches-jahrestagung-2015-der-heinrich-boell-stiftung-baden-wuerttemberg/",
        "gruen-digital.de.jahrestagung.html",
    ),
    ("https://www.rechtambild.de/2011/10/bgh-marions-kochbuch-de/", "rechtambild.de.kochbuch.html"),
    (
        "http://www.internet-law.de/2011/07/verstost-der-ausschluss-von-pseudonymen-bei-google-gegen-deutsches-recht.html",
        "internet-law.de.pseudonymen.html",
    ),
    (
        "https://correctiv.org/aktuelles/neue-rechte/2019/05/14/wir-haben-bereits-die-zusage",
        "correctiv.org.zusage.html",
    ),
    (
        "https://www.sueddeutsche.de/wirtschaft/bahn-flixbus-flixtrain-deutschlandtakt-fernverkehr-1.4445845",
        "sueddeutsche.de.flixtrain.html",
    ),
    ("https://www.adac.de/rund-ums-fahrzeug/tests/kindersicherheit/kindersitztest-2018/", "adac.de.kindersitze.html"),
    (
        "https://www.caktusgroup.com/blog/2015/06/08/testing-client-side-applications-django-post-mortem/",
        "caktusgroup.com.django.html",
    ),
    ("https://www.basicthinking.de/blog/2018/12/05/erfolgreiche-tweets-zutaten/", "basicthinking.de.tweets.html"),
    (
        "https://www.incurvy.de/trends-grosse-groessen/wellness-gesichtsbehandlung-plaisir-daromes/",
        "incurvy.de.wellness.html",
    ),
    ("https://www.dw.com/en/uncork-the-mystery-of-germanys-fr%C3%BChburgunder/a-16863843", "dw.com.uncork.html"),
    (
        "https://www.jolie.de/stars/adele-10-kilo-abgenommen-sie-zeigt-sich-schlanker-denn-je-200226.html",
        "jolie.de.adele.html",
    ),
    (
        "https://www.speicherguide.de/digitalisierung/faktor-mensch/schwierige-gespraeche-so-gehts-24376.aspx",
        "speicherguide.de.schwierige.html",
    ),
    ("https://novalanalove.com/ear-candy/", "novalanalove.com.ear-candy.html"),
    ("http://www.franziska-elea.de/2019/02/10/das-louis-vuitton-missgeschick/", "franziska-elea.de.vuitton.html"),
    (
        "https://www.brigitte.de/liebe/persoenlichkeit/ikigai-macht-dich-sofort-gluecklicher--10972896.html",
        "brigitte.de.ikigai.html",
    ),
    (
        "https://www.changelog.blog/zwischenbilanz-jan-kegelberg-ueber-tops-und-flops-bei-der-transformation-von-sportscheck/",
        "changelog.blog.zwischenbilanz.html",
    ),
    (
        "https://threatpost.com/android-ransomware-spreads-via-sex-simulation-game-links-on-reddit-sms/146774/",
        "threatpost.com.android.html",
    ),
    (
        "https://www.theverge.com/2019/7/3/20680681/ios-13-beta-3-facetime-attention-correction-eye-contact",
        "theverge.com.ios13.html",
    ),
    ("https://en.wikipedia.org/wiki/T-distributed_stochastic_neighbor_embedding", "en.wikipedia.org.tsne.html"),
    (
        "https://mixed.de/vrodo-deals-vr-taugliches-notebook-fuer-83215-euro-99-cent-leihfilme-bei-amazon-psvr/",
        "mixed.de.vrodo.html",
    ),
    ("https://majkaswelt.com/top-5-fashion-must-haves-2018-werbung/", "majkaswelt.com.fashion.html"),
    (
        "https://erp-news.info/erp-interview-mit-um-digitale-assistenten-und-kuenstliche-intelligenz-ki/",
        "erp-news.info.interview.html",
    ),
    ("https://lady50plus.de/2019/06/19/sekre-mystery-bag/", "lady50plus.de.sekre.html"),
    (
        "https://www.psl.eu/actualites/luniversite-psl-quand-les-grandes-ecoles-font-universite",
        "psl.eu.luniversite.html",
    ),
    ("http://www.sauvonsluniversite.fr/spip.php?article8532", "sauvonsluniversite.com.spip.html"),
    (
        "https://www.franceculture.fr/emissions/le-journal-des-idees/le-journal-des-idees-emission-du-mardi-14-janvier-2020",
        "franceculture.fr.idees.html",
    ),
    (
        "https://vancouversun.com/technology/microsoft-moves-to-erase-its-carbon-footprint-from-the-atmosphere-in-climate-push/wcm/76e426d9-56de-40ad-9504-18d5101013d2",
        "vancouversun.com.microsoft.html",
    ),
    (
        "https://www.lanouvellerepublique.fr/indre-et-loire/commune/saint-martin-le-beau/family-park-la-derniere-saison-a-saint-martin-le-beau",
        "lanouvellerepublique.fr.martin.html",
    ),
    ("http://blog.python.org/2016/12/python-360-is-now-available.html", "blog.python.org.html"),
    ("https://creativecommons.org/about/", "creativecommons.org.html"),
    ("https://www.creativecommons.at/faircoin-hackathon", "creativecommons.at.faircoin.html"),
    (
        "https://en.blog.wordpress.com/2019/06/19/want-to-see-a-more-diverse-wordpress-contributor-community-so-do-we/",
        "blog.wordpress.com.diverse.html",
    ),
    (
        "https://netzpolitik.org/2016/die-cider-connection-abmahnungen-gegen-nutzer-von-creative-commons-bildern/",
        "netzpolitik.org.abmahnungen.html",
    ),
    ("https://www.befifty.de/home/2017/7/12/unter-uns-montauk", "befifty.montauk.html"),
    ("https://www.soundofscience.fr/1927", "soundofscience.fr.1927.html"),
    ("https://laviedesidees.fr/L-evaluation-et-les-listes-de.html", "laviedesidees.fr.evaluation.html"),
    (
        "https://www.theguardian.com/education/2020/jan/20/thousands-of-uk-academics-treated-as-second-class-citizens",
        "theguardian.com.academics.html",
    ),
    ("https://phys.org/news/2019-10-flint-flake-tool-partially-birch.html", "phys.org.tool.html"),
    (
        "https://gregoryszorc.com/blog/2020/01/13/mercurial%27s-journey-to-and-reflections-on-python-3/",
        "gregoryszorc.com.python3.html",
    ),
    ("https://www.pluralsight.com/tech-blog/managing-python-environments/", "pluralsight.com.python.html"),
    ("https://stackoverflow.blog/2020/01/20/what-is-rust-and-why-is-it-so-popular/", "stackoverflow.com.rust.html"),
    (
        "https://www.dw.com/en/berlin-confronts-germanys-colonial-past-with-new-initiative/a-52060881",
        "dw.com.colonial.html",
    ),
    (
        "https://www.theplanetarypress.com/2020/01/management-of-intact-forestlands-by-indigenous-peoples-key-to-protecting-climate/",
        "theplanetarypress.com.forestlands.html",
    ),
    (
        "https://wikimediafoundation.org/news/2020/01/15/access-to-wikipedia-restored-in-turkey-after-more-than-two-and-a-half-years/",
        "wikimediafoundation.org.turkey.html",
    ),
    (
        "https://www.reuters.com/article/us-awards-sag/parasite-scores-upset-at-sag-awards-boosting-oscar-chances-idUSKBN1ZI0EH",
        "reuters.com.parasite.html",
    ),
    (
        "https://www.nationalgeographic.co.uk/environment-and-conservation/2020/01/ravenous-wild-goats-ruled-island-over-century-now-its-being",
        "nationalgeographic.co.uk.goats.html",
    ),
    ("https://www.nature.com/articles/d41586-019-02790-3", "nature.com.telescope.html"),
    (
        "https://www.salon.com/2020/01/10/despite-everything-u-s-emissions-dipped-in-2019_partner/",
        "salon.com.emissions.html",
    ),
    ("https://www.gofeminin.de/abnehmen/wie-kann-ich-schnell-abnehmen-s1431651.html", "gofeminin.de.abnehmen.html"),
    ("https://crazy-julia.de/beauty-tipps-die-jede-braut-kennen-sollte/", "crazy-julia.de.tipps.html"),
    (
        "https://www.politische-bildung-brandenburg.de/themen/land-und-leute/homo-brandenburgensis",
        "brandenburg.de.homo-brandenburgensis.html",
    ),
    (
        "https://skateboardmsm.de/news/the-captains-quest-2017-contest-auf-schwimmender-miniramp-am-19-august-in-dormagen.html",
        "skateboardmsm.de.dormhagen.html",
    ),
    (
        "https://knowtechie.com/rocket-pass-4-in-rocket-league-brings-with-it-a-new-rally-inspired-car/",
        "knowtechie.com.rally.html",
    ),
    ("https://boingboing.net/2013/07/19/hating-millennials-the-preju.html", "boingboing.net.millenials.html"),
    (
        "http://www.spreeblick.com/blog/2006/07/29/aus-aus-alles-vorbei-habeck-macht-die-stahnke/",
        "spreeblick.com.habeck.html",
    ),
    ("https://github.blog/2019-03-29-leader-spotlight-erin-spiceland/", "github.blog.spiceland.html"),
    (
        "https://www.sonntag-sachsen.de/emanuel-scobel-wird-thomanerchor-geschaeftsfuehrer",
        "sonntag-sachsen.de.emanuel.html",
    ),
    ("https://www.spiegel.de/spiegel/print/d-161500790.html", "spiegel.de.albtraum.html"),
    ("https://lemire.me/blog/2019/08/02/json-parsing-simdjson-vs-json-for-modern-c/", "lemire.me.json.html"),
    (
        "https://www.zeit.de/mobilitaet/2020-01/zugverkehr-christian-lindner-hochgeschwindigkeitsstrecke-eu-kommission",
        "zeit.de.zugverkehr.html",
    ),
    ("https://www.computerbase.de/2007-06/htc-touch-bald-bei-o2-als-xda-nova/", "computerbase.de.htc.html"),
    (
        "http://www.chineselyrics4u.com/2011/07/zhi-neng-xiang-nian-ni-jam-hsiao-jing.html",
        "chineselyrics4u.com.zhineng.html",
    ),
    (
        "https://meedia.de/2016/03/08/einstieg-ins-tv-geschaeft-wie-freenet-privatkunden-fuer-antennen-tv-in-hd-qualitaet-gewinnen-will/",
        "meedia.de.freenet.html",
    ),
    (
        "https://www.telemedicus.info/article/2766-Rezension-Haerting-Internetrecht,-5.-Auflage-2014.html",
        "telemedicus.info.rezension.html",
    ),
    (
        "https://www.cnet.de/88130484/so-koennen-internet-user-nach-dem-eugh-urteil-fuer-den-schutz-sensibler-daten-sorgen",
        "cnet.de.schutz.html",
    ),
    (
        "https://www.vice.com/en_uk/article/d3avvm/the-amazon-is-on-fire-and-the-smoke-can-be-seen-from-space",
        "vice.com.amazon.html",
    ),
    ("https://www.heise.de/newsticker/meldung/Lithium-aus-dem-Schredder-4451133.html", "heise.de.lithium.html"),
    ("https://www.chip.de/test/Beef-Maker-von-Aldi-im-Test_154632771.html", "chip.de.beef.html"),
    (
        "https://plentylife.blogspot.com/2017/05/strong-beautiful-pamela-reif-rezension.html",
        "plentylife.blogspot.pamela-reif.html",
    ),
    (
        "https://www.modepilot.de/2019/05/21/geht-euch-auch-so-oder-auf-reisen-nie-ohne-meinen-duschkopf/",
        "modepilot.de.duschkopf.html",
    ),
    ("http://iloveponysmag.com/2018/05/24/barbour-coastal/", "iloveponysmag.com.barbour.html"),
    ("https://moritz-meyer.net/blog/vreni-frost-instagram-abmahnung/", "moritz-meyer.net.vreni.html"),
    ("https://scilogs.spektrum.de/engelbart-galaxis/die-ablehnung-der-gendersprache/", "spektrum.de.engelbart.html"),
    (
        "https://buchperlen.wordpress.com/2013/10/20/leandra-lou-der-etwas-andere-modeblog-jetzt-auch-zwischen-buchdeckeln/",
        "buchperlen.wordpress.com.html",
    ),
    ("http://kulinariaathome.wordpress.com/2012/12/08/mandelplatzchen/", "kulinariaathome.com.mandelplätzchen.html"),
    (
        "https://de.creativecommons.org/index.php/2014/03/20/endlich-wird-es-spannend-die-nc-einschraenkung-nach-deutschem-recht/",
        "de.creativecommons.org.endlich.html",
    ),
    (
        "https://www.scmp.com/comment/opinion/article/3046526/taiwanese-president-tsai-ing-wens-political-playbook-should-be",
        "scmp.com.playbook.html",
    ),
    (
        "https://www.faz.net/aktuell/wirtschaft/nutzerbasierte-abrechnung-musik-stars-fordern-neues-streaming-modell-16604622.html",
        "faz.net.streaming.html",
    ),
    (
        "https://www.ndr.de/nachrichten/info/16-Coronavirus-Update-Wir-brauchen-Abkuerzungen-bei-der-Impfstoffzulassung,podcastcoronavirus140.html",
        "ndr.de.podcastcoronavirus140.html",
    ),
    ("https://www.mercurynews.com/2023/01/16/letters-1119/", "mercurynews.com.2023.01.16.letters-1119.html"),
    ("http://www.pcgamer.com/2012/08/09/skyrim-part-1/", "pcgamer.com.skyrim.html"),
    ("https://www.mirror.co.uk/news/world-news/mum-toddler-2-migrant-camp-35001555", "mirror.co.uk.migrant-camp.html"),
    ("https://www.organicgardener.com.au/grow-your-own-pepitas/", "organicgardener.com.au.pepitas.html"),
    (
        "https://www.aol.com/lifestyle/pamela-anderson-finally-found-freedom-160000320.html",
        "aol.com.pamela-anderson.html",
    ),
    ("https://alakoweyoruba.blogspot.com/2019/08/odun-tuntun-wole.html", "alakoweyoruba.blogspot.com.odun-tuntun.html"),
    ("https://www.theregister.com/2023/10/11/uk_us_data_bridge/", "theregister.com.data_bridge.html"),
    (
        "https://www.dailymail.co.uk/lifestyle/article-15678899/Can-natural-deodorant-pits-dry-tested-13-3-actually-worked.html",
        "dailymail.co.uk.deodorant.html",
    ),
    ("https://arr.news/2026/11/27/157th-kingston-show-5-6-december-2026/", "arr.news.kingston_show.html"),
    (
        "https://www.yarrawongachronicle.com.au/sport/pigeons-sign-key-forward/",
        "yarrawongachronicle.com.au.pigeons.html",
    ),
    ("https://www.sheppnews.com.au/property/house/", "sheppnews.com.au.house.html"),
];

fn extract_cases(xmloutput: bool, formatting: bool) {
    let url = "https://die-partei.net/luebeck/2012/05/31/das-ministerium-fur-club-kultur-informiert/";
    let result = load(url, xmloutput, formatting);
    assert!(!result.contains("Impressum"), "{url}: not {}", "Impressum");
    assert!(result.contains("Die GEMA dreht völlig am Zeiger!"), "{url}: {}", "Die GEMA dreht völlig am Zeiger!");
    let url = "https://www.bmjv.de/DE/Verbraucherportal/KonsumImAlltag/TransparenzPreisanpassung/TransparenzPreisanpassung_node.html";
    let result = load(url, xmloutput, formatting);
    assert!(!result.contains("Impressum"), "{url}: not {}", "Impressum");
    assert!(
        result.contains("Anbieter von Fernwärme haben innerhalb ihres Leitungsnetzes ein Monopol"),
        "{url}: {}",
        "Anbieter von Fernwärme haben innerhalb ihres Leitungsnetzes ein Monopol"
    );
    let url = "https://denkanstoos.wordpress.com/2012/04/11/denkanstoos-april-2012/";
    let result = load(url, xmloutput, formatting);
    assert!(result.contains("Two or three 10-15 min"), "{url}: {}", "Two or three 10-15 min");
    assert!(result.contains("What type? Etc. (30 mins)"), "{url}: {}", "What type? Etc. (30 mins)");
    assert!(
        !result.contains("Dieser Eintrag wurde veröffentlicht"),
        "{url}: not {}",
        "Dieser Eintrag wurde veröffentlicht"
    );
    assert!(!result.contains("Mit anderen Teillen"), "{url}: not {}", "Mit anderen Teillen");
    let url = "https://www.ebrosia.de/beringer-zinfandel-rose-stone-cellars-lieblich-suess";
    let result = load(url, xmloutput, formatting);
    assert!(result.contains("Das Bukett präsentiert sich"), "{url}: {}", "Das Bukett präsentiert sich");
    assert!(!result.contains("Kunden kauften auch"), "{url}: not {}", "Kunden kauften auch");
    assert!(!result.contains("Gutschein sichern"), "{url}: not {}", "Gutschein sichern");
    assert!(
        result.contains("Besonders gut passt er zu asiatischen Gerichten"),
        "{url}: {}",
        "Besonders gut passt er zu asiatischen Gerichten"
    );
    let url = "https://www.landwirt.com/Precision-Farming-Moderne-Sensortechnik-im-Kuhstall,,4229,,Bericht.html";
    let result = load(url, xmloutput, formatting);
    assert!(result.contains("Überwachung der somatischen Zellen"), "{url}: {}", "Überwachung der somatischen Zellen");
    assert!(result.contains("tragbaren Ultraschall-Geräten"), "{url}: {}", "tragbaren Ultraschall-Geräten");
    assert!(result.contains("Kotkonsistenz"), "{url}: {}", "Kotkonsistenz");
    assert!(!result.contains("Anzeigentarife"), "{url}: not {}", "Anzeigentarife");
    assert!(
        !result.contains("Aktuelle Berichte aus dieser Kategorie"),
        "{url}: not {}",
        "Aktuelle Berichte aus dieser Kategorie"
    );
    let url = "http://www.rs-ingenieure.de/de/hochbau/leistungen/tragwerksplanung";
    let result = load(url, xmloutput, formatting);
    if !xmloutput {
        assert!(
            result.contains("Wir bearbeiten alle Leistungsbilder"),
            "{url}: {}",
            "Wir bearbeiten alle Leistungsbilder"
        );
        assert!(!result.contains("Brückenbau"), "{url}: not {}", "Brückenbau");
    }
    let url = "http://www.shingon-reiki.de/reiki-und-schamanismus/";
    let result = load(url, xmloutput, formatting);
    assert!(!result.contains("Catch Evolution"), "{url}: not {}", "Catch Evolution");
    assert!(!result.contains("und gekennzeichnet mit"), "{url}: not {}", "und gekennzeichnet mit");
    assert!(result.contains("Heut geht es"), "{url}: {}", "Heut geht es");
    assert!(result.contains("Ich komme dann zu dir vor Ort."), "{url}: {}", "Ich komme dann zu dir vor Ort.");
    let url = "http://love-hina.ch/news/0409.html";
    let result = load(url, xmloutput, formatting);
    assert!(result.contains("Kapitel 121 ist"), "{url}: {}", "Kapitel 121 ist");
    assert!(!result.contains("Besucher online"), "{url}: not {}", "Besucher online");
    assert!(!result.contains("Kommentare schreiben"), "{url}: not {}", "Kommentare schreiben");
    let url =
        "http://www.cdu-fraktion-erfurt.de/inhalte/aktuelles/entwicklung-der-waldorfschule-ermoeglicht/index.html";
    let result = load(url, xmloutput, formatting);
    assert!(
        result.contains("der steigenden Nachfrage gerecht zu werden."),
        "{url}: {}",
        "der steigenden Nachfrage gerecht zu werden."
    );
    assert!(!result.contains("Zurück zur Übersicht"), "{url}: not {}", "Zurück zur Übersicht");
    assert!(!result.contains("Erhöhung für Zoo-Eintritt"), "{url}: not {}", "Erhöhung für Zoo-Eintritt");
    let url = "https://de.creativecommons.org/index.php/2014/03/20/endlich-wird-es-spannend-die-nc-einschraenkung-nach-deutschem-recht/";
    let result = load(url, xmloutput, formatting);
    assert!(result.contains("das letzte Wort sein kann."), "{url}: {}", "das letzte Wort sein kann.");
    assert!(!result.contains("Ähnliche Beiträge"), "{url}: not {}", "Ähnliche Beiträge");
    let url = "https://piratenpartei-mv.de/blog/2013/09/12/grundeinkommen-ist-ein-menschenrecht/";
    let result = load(url, xmloutput, formatting);
    assert!(
        result.contains("Unter diesem Motto findet am 14. September"),
        "{url}: {}",
        "Unter diesem Motto findet am 14. September"
    );
    assert!(
        result.contains("Volksinitiative Schweiz zum Grundeinkommen."),
        "{url}: {}",
        "Volksinitiative Schweiz zum Grundeinkommen."
    );
    assert!(!result.contains("getaggt mit:"), "{url}: not {}", "getaggt mit:");
    assert!(!result.contains("Was denkst du?"), "{url}: not {}", "Was denkst du?");
    let url = "https://scilogs.spektrum.de/engelbart-galaxis/die-ablehnung-der-gendersprache/";
    let result = load(url, xmloutput, formatting);
    assert!(result.contains("Zweitens wird der Genderstern"), "{url}: {}", "Zweitens wird der Genderstern");
    assert!(result.contains("alldem leider – nichts."), "{url}: {}", "alldem leider – nichts.");
    let url = "http://www.wehranlage-horka.de/veranstaltung/887/";
    let result = load(url, xmloutput, formatting);
    assert!(result.contains("In eine andere Zeit"), "{url}: {}", "In eine andere Zeit");
    assert!(
        result.contains("Während Sie über den Markt schlendern"),
        "{url}: {}",
        "Während Sie über den Markt schlendern"
    );
    assert!(!result.contains("Infos zum Verein"), "{url}: not {}", "Infos zum Verein");
    assert!(!result.contains("nach oben"), "{url}: not {}", "nach oben");
    assert!(!result.contains("Datenschutzerklärung"), "{url}: not {}", "Datenschutzerklärung");
    let url = "https://www.demokratiewebstatt.at/thema/thema-umwelt-und-klima/woher-kommt-die-dicke-luft";
    let result = load(url, xmloutput, formatting);
    assert!(result.contains("Millionen Menschen fahren jeden Tag"), "{url}: {}", "Millionen Menschen fahren jeden Tag");
    assert!(!result.contains("Clipdealer"), "{url}: not {}", "Clipdealer");
    assert!(!result.contains("Teste dein Wissen"), "{url}: not {}", "Teste dein Wissen");
    assert!(!result.contains("Thema: Fußball"), "{url}: not {}", "Thema: Fußball");
    let url = "http://www.simplyscience.ch/teens-liesnach-archiv/articles/wie-entsteht-erdoel.html";
    let result = load(url, xmloutput, formatting);
    assert!(result.contains("Erdöl bildet nach Millionen"), "{url}: {}", "Erdöl bildet nach Millionen");
    assert!(result.contains("Warum wird das Erdöl knapp?"), "{url}: {}", "Warum wird das Erdöl knapp?");
    assert!(
        !result.contains("Die Natur ist aus chemischen Elementen aufgebaut"),
        "{url}: not {}",
        "Die Natur ist aus chemischen Elementen aufgebaut"
    );
    let url = "https://www.rnz.de/nachrichten_artikel,-zz-dpa-Schlaglichter-Frank-Witzel-erhaelt-Deutschen-Buchpreis-2015-_arid,133484.html";
    let result = load(url, xmloutput, formatting);
    assert!(result.contains("Für einen Roman"), "{url}: {}", "Für einen Roman");
    assert!(result.contains("Auszeichnung der Branche."), "{url}: {}", "Auszeichnung der Branche.");
    let url = "https://buchperlen.wordpress.com/2013/10/20/leandra-lou-der-etwas-andere-modeblog-jetzt-auch-zwischen-buchdeckeln/";
    let result = load(url, xmloutput, formatting);
    if !xmloutput {
        assert!(result.contains("Dann sollten Sie erst recht"), "{url}: {}", "Dann sollten Sie erst recht");
        assert!(
            result.contains("als saure Gürkchen entlarvte Ex-Boyfriends."),
            "{url}: {}",
            "als saure Gürkchen entlarvte Ex-Boyfriends."
        );
        assert!(!result.contains("Ähnliche Beiträge"), "{url}: not {}", "Ähnliche Beiträge");
    }
    let url = "http://www.toralin.de/schmierfett-reparierend-verschlei-y-910.html";
    let result = load(url, xmloutput, formatting);
    assert!(
        result.contains("künftig das XADO-Schutzfett verwenden."),
        "{url}: {}",
        "künftig das XADO-Schutzfett verwenden."
    );
    assert!(result.contains("bis zu 50% Verschleiß."), "{url}: {}", "bis zu 50% Verschleiß.");
    assert!(
        result.contains("Die Lebensdauer von Bauteilen erhöht sich beträchtlich."),
        "{url}: {}",
        "Die Lebensdauer von Bauteilen erhöht sich beträchtlich."
    );
    assert!(!result.contains("Newsletter"), "{url}: not {}", "Newsletter");
    assert!(
        !result.contains("Sie könnten auch an folgenden Artikeln interessiert sein"),
        "{url}: not {}",
        "Sie könnten auch an folgenden Artikeln interessiert sein"
    );
    let url = "https://www.fairkom.eu/about";
    let result = load(url, xmloutput, formatting);
    assert!(
        result.contains("ein gemeinwohlorientiertes Partnerschaftsnetzwerk"),
        "{url}: {}",
        "ein gemeinwohlorientiertes Partnerschaftsnetzwerk"
    );
    assert!(
        result.contains("Stimmberechtigung bei der Generalversammlung."),
        "{url}: {}",
        "Stimmberechtigung bei der Generalversammlung."
    );
    assert!(!result.contains("support@fairkom.eu"), "{url}: not {}", "support@fairkom.eu");
    let url = "https://futurezone.at/digital-life/uber-konkurrent-lyft-startet-mit-waymo-robotertaxis-in-usa/400487461";
    let result = load(url, xmloutput, formatting);
    assert!(
        result.contains("Einige Kunden des Fahrdienst-Vermittler Lyft"),
        "{url}: {}",
        "Einige Kunden des Fahrdienst-Vermittler Lyft"
    );
    assert!(result.contains("zeitweise rund vier Prozent."), "{url}: {}", "zeitweise rund vier Prozent.");
    assert!(!result.contains("Allgemeine Nutzungsbedingungen"), "{url}: not {}", "Allgemeine Nutzungsbedingungen");
    assert!(
        !result.contains("Waymo bittet Autohersteller um Geld"),
        "{url}: not {}",
        "Waymo bittet Autohersteller um Geld"
    );
    let url = "http://www.hundeverein-kreisunna.de/unserverein.html";
    let result = load(url, xmloutput, formatting);
    assert!(result.contains("Beate und Norbert Olschewski"), "{url}: {}", "Beate und Norbert Olschewski");
    assert!(
        result.contains("ein Familienmitglied und unser Freund."),
        "{url}: {}",
        "ein Familienmitglied und unser Freund."
    );
    assert!(!result.contains("zurück zur Startseite"), "{url}: not {}", "zurück zur Startseite");
    let url = "https://viehbacher.com/de/steuerrecht";
    let result = load(url, xmloutput, formatting);
    assert!(
        result.contains("und wirtschaftlich orientierte Privatpersonen"),
        "{url}: {}",
        "und wirtschaftlich orientierte Privatpersonen"
    );
    assert!(result.contains("rund um die Uhr."), "{url}: {}", "rund um die Uhr.");
    assert!(result.contains("Mensch im Mittelpunkt."), "{url}: {}", "Mensch im Mittelpunkt.");
    assert!(!result.contains("Was sind Cookies?"), "{url}: not {}", "Was sind Cookies?");
    let url = "http://www.jovelstefan.de/2011/09/11/gefallt-mir/";
    let result = load(url, xmloutput, formatting);
    assert!(result.contains("Manchmal überrascht einen"), "{url}: {}", "Manchmal überrascht einen");
    assert!(result.contains("kein Meisterwerk war!"), "{url}: {}", "kein Meisterwerk war!");
    assert!(!result.contains("Pingback von"), "{url}: not {}", "Pingback von");
    assert!(!result.contains("Kommentare geschlossen"), "{url}: not {}", "Kommentare geschlossen");
    let url = "https://www.stuttgart.de/item/show/132240/1";
    let result = load(url, xmloutput, formatting);
    assert!(result.contains("Das Bohnenviertel entstand"), "{url}: {}", "Das Bohnenviertel entstand");
    assert!(result.contains("sich herrlich entspannen."), "{url}: {}", "sich herrlich entspannen.");
    assert!(!result.contains("Nützliche Links"), "{url}: not {}", "Nützliche Links");
    assert!(!result.contains("Mehr zum Thema"), "{url}: not {}", "Mehr zum Thema");
    let url = "http://kulinariaathome.wordpress.com/2012/12/08/mandelplatzchen/";
    let result = load(url, xmloutput, formatting);
    assert!(result.contains("zu einem glatten Teig verarbeiten."), "{url}: {}", "zu einem glatten Teig verarbeiten.");
    assert!(result.contains("goldbraun sind."), "{url}: {}", "goldbraun sind.");
    assert!(result.contains("200 g Zucker"), "{url}: {}", "200 g Zucker");
    assert!(
        result.contains("Ein Backblech mit Backpapier auslegen."),
        "{url}: {}",
        "Ein Backblech mit Backpapier auslegen."
    );
    assert!(!result.contains("Sei der Erste"), "{url}: not {}", "Sei der Erste");
    assert!(!result.contains("Gefällt mir"), "{url}: not {}", "Gefällt mir");
    assert!(
        !result.contains("Trotz sorgfältiger inhaltlicher Kontrolle"),
        "{url}: not {}",
        "Trotz sorgfältiger inhaltlicher Kontrolle"
    );
    let url = "https://kulu-media.com/meta-outage-hits-facebook-instagram-and-messenger/";
    let result = load(url, xmloutput, formatting);
    assert!(
        result.contains("Many users reported being automatically logged out of their accounts"),
        "{url}: {}",
        "Many users reported being automatically logged out of their accounts"
    );
    assert!(!result.contains("Artemis"), "{url}: not {}", "Artemis");
    assert!(!result.contains("splashdown"), "{url}: not {}", "splashdown");
    let url = "https://www.infobae.com/colombia/2026/08/24/terremoto-sacudio-el-bolsillo-de-los-colombianos-el-consumo-cayo-89-tras-el-fuerte-sismo-del-10-de-agosto/";
    let result = load(url, xmloutput, formatting);
    assert!(result.contains("el consumo real del país cayó 8,9%"), "{url}: {}", "el consumo real del país cayó 8,9%");
    assert!(!result.contains("PUBLICIDAD"), "{url}: not {}", "PUBLICIDAD");
    let url = "https://www.eluniverso.com/noticias/seguridad/kenia-brindara-apoyo-para-repatriar-restos-de-michele-sensi-contugi-y-su-esposa-tras-accidente-de-helicoptero-nota/";
    let result = load(url, xmloutput, formatting);
    assert!(result.contains("Kenia facilitará el apoyo necesario"), "{url}: {}", "Kenia facilitará el apoyo necesario");
    assert!(!result.contains("Publicidad"), "{url}: not {}", "Publicidad");
    let url = "https://www.aljazeera.com/news/2026/6/11/thousands-of-malawians-flee-homes-in-south-africa-amid-xenophobic-threats";
    let result = load(url, xmloutput, formatting);
    assert!(result.contains("More than 3,000 Malawians"), "{url}: {}", "More than 3,000 Malawians");
    assert!(!result.contains("Recommended Stories"), "{url}: not {}", "Recommended Stories");
    assert!(
        !result.contains("Fearful foreign nationals in South Africa forced out of their homes"),
        "{url}: not {}",
        "Fearful foreign nationals in South Africa forced out of their homes"
    );
    let url = "http://schleifen.ucoz.de/blog/briefe/2010-10-26-18";
    let result = load(url, xmloutput, formatting);
    assert!(result.contains("Es war gesagt,"), "{url}: {}", "Es war gesagt,");
    assert!(result.contains("Symbol auf dem Finger haben"), "{url}: {}", "Symbol auf dem Finger haben");
    assert!(!result.contains("Aufrufe:"), "{url}: not {}", "Aufrufe:");
    let url = "https://www.austria.info/de/aktivitaten/radfahren/radfahren-in-der-weltstadt-salzburg";
    let result = load(url, xmloutput, formatting);
    assert!(result.contains("Salzburg liebt seine Radfahrer."), "{url}: {}", "Salzburg liebt seine Radfahrer.");
    assert!(result.contains("Puls einsaugen zu lassen."), "{url}: {}", "Puls einsaugen zu lassen.");
    assert!(
        !result.contains("Das könnte Sie auch interessieren ..."),
        "{url}: not {}",
        "Das könnte Sie auch interessieren ..."
    );
    assert!(
        !result.contains("So macht Radfahren sonst noch Spaß"),
        "{url}: not {}",
        "So macht Radfahren sonst noch Spaß"
    );
    let url = "https://www.modepilot.de/2019/05/21/geht-euch-auch-so-oder-auf-reisen-nie-ohne-meinen-duschkopf/";
    let result = load(url, xmloutput, formatting);
    assert!(
        result.contains("Allerdings sieht es wie ein Dildo aus,"),
        "{url}: {}",
        "Allerdings sieht es wie ein Dildo aus,"
    );
    assert!(result.contains("gibt Bescheid, ne?"), "{url}: {}", "gibt Bescheid, ne?");
    assert!(!result.contains("Ähnliche Beiträge"), "{url}: not {}", "Ähnliche Beiträge");
    assert!(
        !result.contains("Deine E-Mail (bleibt natürlich unter uns)"),
        "{url}: not {}",
        "Deine E-Mail (bleibt natürlich unter uns)"
    );
    let url = "https://www.otto.de/twoforfashion/strohtasche/";
    let result = load(url, xmloutput, formatting);
    assert!(
        result.contains("Ob rund oder kastenförmig, ob dezent oder auffällig"),
        "{url}: {}",
        "Ob rund oder kastenförmig, ob dezent oder auffällig"
    );
    assert!(result.contains("XX, Die Redaktion"), "{url}: {}", "XX, Die Redaktion");
    assert!(!result.contains(" Kommentieren"), "{url}: not {}", " Kommentieren");
    assert!(!result.contains("Dienstag, 4. Juni 2019"), "{url}: not {}", "Dienstag, 4. Juni 2019");
    let url = "http://iloveponysmag.com/2018/05/24/barbour-coastal/";
    let result = load(url, xmloutput, formatting);
    assert!(
        result.contains("Eine meiner besten Entscheidungen bisher:"),
        "{url}: {}",
        "Eine meiner besten Entscheidungen bisher:"
    );
    assert!(
        result.contains("Verlassenes Gewächshaus meets versteckter Deich"),
        "{url}: {}",
        "Verlassenes Gewächshaus meets versteckter Deich"
    );
    assert!(
        result.contains("Der Hundestrand in Stein an der Ostsee"),
        "{url}: {}",
        "Der Hundestrand in Stein an der Ostsee"
    );
    assert!(!result.contains("Tags: Barbour,"), "{url}: not {}", "Tags: Barbour,");
    assert!(result.contains("Bitte (noch) mehr Bilder von Helle"), "{url}: {}", "Bitte (noch) mehr Bilder von Helle");
    assert!(!result.contains("Hinterlasse einen Kommentar"), "{url}: not {}", "Hinterlasse einen Kommentar");
    let url = "https://moritz-meyer.net/blog/vreni-frost-instagram-abmahnung/";
    let result = load(url, xmloutput, formatting);
    assert!(
        result.contains("Das ist alles nicht gekennzeichnet, wie soll ich wissen"),
        "{url}: {}",
        "Das ist alles nicht gekennzeichnet, wie soll ich wissen"
    );
    assert!(
        result.contains("Instagramshops machen es Abmahnanwälten leicht"),
        "{url}: {}",
        "Instagramshops machen es Abmahnanwälten leicht"
    );
    assert!(!result.contains("Diese Geschichte teilen"), "{url}: not {}", "Diese Geschichte teilen");
    assert!(!result.contains("Ähnliche Beiträge "), "{url}: not {}", "Ähnliche Beiträge ");
    assert!(
        result.contains("Ich bin der Ansicht, abwarten und Tee trinken."),
        "{url}: {}",
        "Ich bin der Ansicht, abwarten und Tee trinken."
    );
    assert!(
        result.contains("Danke für dein Feedback. Auch zum Look meiner Seite."),
        "{url}: {}",
        "Danke für dein Feedback. Auch zum Look meiner Seite."
    );
    assert!(
        !result.contains("Diese Website verwendet Akismet, um Spam zu reduzieren."),
        "{url}: not {}",
        "Diese Website verwendet Akismet, um Spam zu reduzieren."
    );
    let url = "http://www.womencantalksports.com/top-10-women-talking-sports/";
    let result = load(url, xmloutput, formatting);
    assert!(result.contains("Keep Talking Sports!"), "{url}: {}", "Keep Talking Sports!");
    assert!(!result.contains("Category: Blog Popular"), "{url}: not {}", "Category: Blog Popular");
    assert!(!result.contains("Copyright Women Can Talk Sports."), "{url}: not {}", "Copyright Women Can Talk Sports.");
    assert!(
        !result.contains("Submit your sports question below"),
        "{url}: not {}",
        "Submit your sports question below"
    );
    assert!(result.contains("3.Charlotte Jones Anderson"), "{url}: {}", "3.Charlotte Jones Anderson");
    let url = "https://plentylife.blogspot.com/2017/05/strong-beautiful-pamela-reif-rezension.html";
    let result = load(url, xmloutput, formatting);
    assert!(
        result.contains("Schönheit kommt für Pamela von Innen und Außen"),
        "{url}: {}",
        "Schönheit kommt für Pamela von Innen und Außen"
    );
    assert!(
        result.contains("Die Workout Übungen kannte ich bereits"),
        "{url}: {}",
        "Die Workout Übungen kannte ich bereits"
    );
    assert!(result.contains("Great post, I like your blog"), "{url}: {}", "Great post, I like your blog");
    assert!(!result.contains("Links zu diesem Post"), "{url}: not {}", "Links zu diesem Post");
    assert!(!result.contains("mehr über mich ♥"), "{url}: not {}", "mehr über mich ♥");
    assert!(
        !result.contains("Bitte beachte auch die Datenschutzerklärung von Google."),
        "{url}: not {}",
        "Bitte beachte auch die Datenschutzerklärung von Google."
    );
    let url = "https://www.luxuryhaven.co/2019/05/nam-nghi-phu-quoc-unbound-collection-by-hyatt-officially-opens.html";
    let result = load(url, xmloutput, formatting);
    assert!(
        result.contains("Grounded in sustainable architecture and refined Vietnamese craftsmanship,"),
        "{url}: {}",
        "Grounded in sustainable architecture and refined Vietnamese craftsmanship,"
    );
    assert!(result.contains("and Carmelo Resort"), "{url}: {}", "and Carmelo Resort");
    assert!(
        result.contains("OMG what a beautiful place to stay! "),
        "{url}: {}",
        "OMG what a beautiful place to stay! "
    );
    assert!(!result.contains("Food Advertising by"), "{url}: not {}", "Food Advertising by");
    assert!(result.contains("Dining and Drinking"), "{url}: {}", "Dining and Drinking");
    assert!(
        !result.contains("A lovely note makes a beautiful day!"),
        "{url}: not {}",
        "A lovely note makes a beautiful day!"
    );
    let url = "https://www.luxuriousmagazine.com/2019/06/royal-salute-polo-rome/";
    let result = load(url, xmloutput, formatting);
    assert!(result.contains("Argentina, the birthplace of polo."), "{url}: {}", "Argentina, the birthplace of polo.");
    assert!(
        result.contains("Simon Wittenberg travels to the Eternal City in Italy"),
        "{url}: {}",
        "Simon Wittenberg travels to the Eternal City in Italy"
    );
    assert!(!result.contains("Luxury and lifestyle articles"), "{url}: not {}", "Luxury and lifestyle articles");
    assert!(!result.contains("Pinterest"), "{url}: not {}", "Pinterest");
    let url = "https://www.chip.de/tests/akkuschrauber-werkzeug-co,82197/5";
    let result = load(url, xmloutput, formatting);
    assert!(
        result.contains("Werkzeug für Heimwerker und Baumarkt-Artikel"),
        "{url}: {}",
        "Werkzeug für Heimwerker und Baumarkt-Artikel"
    );
    assert!(!result.contains("Newsletter"), "{url}: not {}", "Newsletter");
    let url = "https://www.gruen-digital.de/2015/01/digitalpolitisches-jahrestagung-2015-der-heinrich-boell-stiftung-baden-wuerttemberg/";
    let result = load(url, xmloutput, formatting);
    assert!(result.contains("Prof. Dr. Caja Thimm"), "{url}: {}", "Prof. Dr. Caja Thimm");
    assert!(result.contains("zur Anmeldung."), "{url}: {}", "zur Anmeldung.");
    assert!(!result.contains("Next post"), "{url}: not {}", "Next post");
    assert!(!result.contains("Aus den Ländern"), "{url}: not {}", "Aus den Ländern");
    let url = "https://www.rechtambild.de/2011/10/bgh-marions-kochbuch-de/";
    let result = load(url, xmloutput, formatting);
    assert!(result.contains("Leitsätze des Gerichts"), "{url}: {}", "Leitsätze des Gerichts");
    // the fork asserts a bare string here, which always holds: "III. Die Revision der Beklagten"
    assert!(!result.contains("twittern"), "{url}: not {}", "twittern");
    assert!(!result.contains("Ähnliche Beiträge"), "{url}: not {}", "Ähnliche Beiträge");
    assert!(!result.contains("d.toelle[at]rechtambild.de"), "{url}: not {}", "d.toelle[at]rechtambild.de");
    let url = "http://www.internet-law.de/2011/07/verstost-der-ausschluss-von-pseudonymen-bei-google-gegen-deutsches-recht.html";
    let result = load(url, xmloutput, formatting);
    assert!(
        result.contains("Wann Blogs einer Impressumspflicht unterliegen,"),
        "{url}: {}",
        "Wann Blogs einer Impressumspflicht unterliegen,"
    );
    assert!(!result.contains("Über mich"), "{url}: not {}", "Über mich");
    assert!(
        !result.contains("Gesetzes- und Rechtsprechungszitate werden automatisch"),
        "{url}: not {}",
        "Gesetzes- und Rechtsprechungszitate werden automatisch"
    );
    assert!(
        result.contains("Mit Verlaub, ich halte das für groben Unsinn."),
        "{url}: {}",
        "Mit Verlaub, ich halte das für groben Unsinn."
    );
    let url = "https://www.telemedicus.info/article/2766-Rezension-Haerting-Internetrecht,-5.-Auflage-2014.html";
    let result = load(url, xmloutput, formatting);
    if !xmloutput {
        assert!(result.contains("Aufbau und Inhalt"), "{url}: {}", "Aufbau und Inhalt");
        assert!(result.contains("Verlag Dr. Otto Schmidt"), "{url}: {}", "Verlag Dr. Otto Schmidt");
        assert!(!result.contains("Handbuch"), "{url}: not {}", "Handbuch");
        assert!(!result.contains("Drucken"), "{url}: not {}", "Drucken");
        assert!(!result.contains("Ähnliche Artikel"), "{url}: not {}", "Ähnliche Artikel");
        assert!(!result.contains("Anzeige:"), "{url}: not {}", "Anzeige:");
    }
    let url = "https://www.cnet.de/88130484/so-koennen-internet-user-nach-dem-eugh-urteil-fuer-den-schutz-sensibler-daten-sorgen";
    let result = load(url, xmloutput, formatting);
    assert!(
        result.contains("Auch der Verweis auf ehrverletzende Bewertungen"),
        "{url}: {}",
        "Auch der Verweis auf ehrverletzende Bewertungen"
    );
    assert!(
        !result.contains("Fanden Sie diesen Artikel nützlich?"),
        "{url}: not {}",
        "Fanden Sie diesen Artikel nützlich?"
    );
    assert!(!result.contains("Kommentar hinzufügen"), "{url}: not {}", "Kommentar hinzufügen");
    if !xmloutput {
        assert!(!result.contains("Anja Schmoll-Trautmann"), "{url}: not {}", "Anja Schmoll-Trautmann");
        assert!(!result.contains("Aktuell"), "{url}: not {}", "Aktuell");
    }
    let url = "https://correctiv.org/aktuelles/neue-rechte/2019/05/14/wir-haben-bereits-die-zusage";
    let result = load(url, xmloutput, formatting);
    assert!(
        !result.contains("Alle Artikel zu unseren Recherchen"),
        "{url}: not {}",
        "Alle Artikel zu unseren Recherchen"
    );
    assert!(
        result.contains("Vorweg: Die beteiligten AfD-Politiker"),
        "{url}: {}",
        "Vorweg: Die beteiligten AfD-Politiker"
    );
    assert!(
        result.contains("ist heute Abend um 21 Uhr auch im ZDF-Magazin Frontal"),
        "{url}: {}",
        "ist heute Abend um 21 Uhr auch im ZDF-Magazin Frontal"
    );
    assert!(
        !result.contains("Wir informieren Sie regelmäßig zum Thema Neue Rechte"),
        "{url}: not {}",
        "Wir informieren Sie regelmäßig zum Thema Neue Rechte"
    );
    assert!(!result.contains("Kommentar verfassen"), "{url}: not {}", "Kommentar verfassen");
    assert!(!result.contains("weiterlesen"), "{url}: not {}", "weiterlesen");
    let url = "https://www.sueddeutsche.de/wirtschaft/bahn-flixbus-flixtrain-deutschlandtakt-fernverkehr-1.4445845";
    let result = load(url, xmloutput, formatting);
    assert!(!result.contains("05:28 Uhr"), "{url}: not {}", "05:28 Uhr");
    assert!(
        result.contains("Bahn-Konkurrenten wie Flixbus fürchten durch den geplanten Deutschlandtakt"),
        "{url}: {}",
        "Bahn-Konkurrenten wie Flixbus fürchten durch den geplanten Deutschlandtakt"
    );
    assert!(!result.contains("ICE im S-Bahn-Takt"), "{url}: not {}", "ICE im S-Bahn-Takt");
    assert!(
        !result.contains("Diskussion zu diesem Artikel auf:"),
        "{url}: not {}",
        "Diskussion zu diesem Artikel auf:"
    );
    assert!(
        !result.contains("Berater-Affäre bringt Bahnchef Lutz in Bedrängnis"),
        "{url}: not {}",
        "Berater-Affäre bringt Bahnchef Lutz in Bedrängnis"
    );
    assert!(
        result.contains("auch der Bus ein klimafreundliches Verkehrsmittel sei"),
        "{url}: {}",
        "auch der Bus ein klimafreundliches Verkehrsmittel sei"
    );
    let url = "https://www.adac.de/rund-ums-fahrzeug/tests/kindersicherheit/kindersitztest-2018/";
    let result = load(url, xmloutput, formatting);
    assert!(!result.contains("Rund ums Fahrzeug"), "{url}: not {}", "Rund ums Fahrzeug");
    assert!(
        result.contains("in punkto Sicherheit, Bedienung, Ergonomie"),
        "{url}: {}",
        "in punkto Sicherheit, Bedienung, Ergonomie"
    );
    assert!(result.contains("Grenzwert der Richtlinie 2014/79/EU"), "{url}: {}", "Grenzwert der Richtlinie 2014/79/EU");
    assert!(!result.contains("Diesel-Umtauschprämien"), "{url}: not {}", "Diesel-Umtauschprämien");
    assert!(
        result.contains("Besonders bei Babyschalen sollte geprüft werden"),
        "{url}: {}",
        "Besonders bei Babyschalen sollte geprüft werden"
    );
    let url = "https://www.caktusgroup.com/blog/2015/06/08/testing-client-side-applications-django-post-mortem/";
    let result = load(url, xmloutput, formatting);
    assert!(result.contains("Was I losing my mind?"), "{url}: {}", "Was I losing my mind?");
    assert!(
        result.contains("being cached after their first access."),
        "{url}: {}",
        "being cached after their first access."
    );
    assert!(result.contains("Finding a Fix"), "{url}: {}", "Finding a Fix");
    assert!(result.contains("from django.conf import settings"), "{url}: {}", "from django.conf import settings");
    assert!(!result.contains("New Call-to-action"), "{url}: not {}", "New Call-to-action");
    assert!(!result.contains("Contact us"), "{url}: not {}", "Contact us");
    assert!(!result.contains("Back to blog"), "{url}: not {}", "Back to blog");
    assert!(!result.contains("You might also like:"), "{url}: not {}", "You might also like:");
    let url = "https://www.computerbase.de/2007-06/htc-touch-bald-bei-o2-als-xda-nova/";
    let result = load(url, xmloutput, formatting);
    assert!(result.contains("Vor knapp zwei Wochen"), "{url}: {}", "Vor knapp zwei Wochen");
    assert!(
        result.contains("gibt es in der dazugehörigen Vorstellungs-News."),
        "{url}: {}",
        "gibt es in der dazugehörigen Vorstellungs-News."
    );
    assert!(!result.contains("Themen:"), "{url}: not {}", "Themen:");
    assert!(
        !result.contains("bis Januar 2009 Artikel für ComputerBase verfasst."),
        "{url}: not {}",
        "bis Januar 2009 Artikel für ComputerBase verfasst."
    );
    assert!(!result.contains("Warum Werbebanner?"), "{url}: not {}", "Warum Werbebanner?");
    assert!(!result.contains("71 Kommentare"), "{url}: not {}", "71 Kommentare");
    let url = "http://www.chineselyrics4u.com/2011/07/zhi-neng-xiang-nian-ni-jam-hsiao-jing.html";
    let result = load(url, xmloutput, formatting);
    assert!(result.contains("就放心去吧"), "{url}: {}", "就放心去吧");
    assert!(result.contains("Repeat Chorus"), "{url}: {}", "Repeat Chorus");
    assert!(!result.contains("Older post"), "{url}: not {}", "Older post");
    assert!(!result.contains("Thank you for your support!"), "{url}: not {}", "Thank you for your support!");
    let url = "https://www.basicthinking.de/blog/2018/12/05/erfolgreiche-tweets-zutaten/";
    let result = load(url, xmloutput, formatting);
    assert!(result.contains("Frank Thelen, Investor"), "{url}: {}", "Frank Thelen, Investor");
    assert!(
        result.contains("Female founders must constantly consider"),
        "{url}: {}",
        "Female founders must constantly consider"
    );
    assert!(result.contains("Thema des öffentlichen Interesses"), "{url}: {}", "Thema des öffentlichen Interesses");
    assert!(
        !result.contains("Nach langjähriger Tätigkeit im Ausland"),
        "{url}: not {}",
        "Nach langjähriger Tätigkeit im Ausland"
    );
    assert!(
        result.contains("Schaut man ganz genau hin, ist der Habeck-Kommentar"),
        "{url}: {}",
        "Schaut man ganz genau hin, ist der Habeck-Kommentar"
    );
    assert!(
        !result.contains("Mit Absendung des Formulars willige ich"),
        "{url}: not {}",
        "Mit Absendung des Formulars willige ich"
    );
    assert!(!result.contains("Kommentieren"), "{url}: not {}", "Kommentieren");
    let url = "https://meedia.de/2016/03/08/einstieg-ins-tv-geschaeft-wie-freenet-privatkunden-fuer-antennen-tv-in-hd-qualitaet-gewinnen-will/";
    let result = load(url, xmloutput, formatting);
    assert!(
        result.contains("Welche Werbeeinnahmen erwarten Sie hier langfristig?"),
        "{url}: {}",
        "Welche Werbeeinnahmen erwarten Sie hier langfristig?"
    );
    assert!(
        result.contains("wir haben keinerlei Pläne, das zu verändern."),
        "{url}: {}",
        "wir haben keinerlei Pläne, das zu verändern."
    );
    assert!(!result.contains("Nachrichtenüberblick abonnieren"), "{url}: not {}", "Nachrichtenüberblick abonnieren");
    assert!(
        !result.contains("über alle aktuellen Entwicklungen auf dem Laufenden."),
        "{url}: not {}",
        "über alle aktuellen Entwicklungen auf dem Laufenden."
    );
    assert!(!result.contains("Schlagworte"), "{url}: not {}", "Schlagworte");
    assert!(!result.contains("Teilen"), "{url}: not {}", "Teilen");
    assert!(
        !result.contains("Dauerzoff um drohenden UKW-Blackout"),
        "{url}: not {}",
        "Dauerzoff um drohenden UKW-Blackout"
    );
    assert!(
        result.contains("Mobilcom Debitel has charged me for third party"),
        "{url}: {}",
        "Mobilcom Debitel has charged me for third party"
    );
    let url = "https://www.incurvy.de/trends-grosse-groessen/wellness-gesichtsbehandlung-plaisir-daromes/";
    let result = load(url, xmloutput, formatting);
    assert!(result.contains("Zeit für Loslassen und Entspannung."), "{url}: {}", "Zeit für Loslassen und Entspannung.");
    assert!(result.contains("Wie sieht dein Alltag aus?"), "{url}: {}", "Wie sieht dein Alltag aus?");
    assert!(
        result.contains("Erfrischende, abschwellende Augencreme Phyto Contour"),
        "{url}: {}",
        "Erfrischende, abschwellende Augencreme Phyto Contour"
    );
    assert!(
        result.contains("Vielen Dank Anja für deine Tipps rund um Beauty"),
        "{url}: {}",
        "Vielen Dank Anja für deine Tipps rund um Beauty"
    );
    assert!(
        !result.contains("Betreiberin von incurvy Plus Size"),
        "{url}: not {}",
        "Betreiberin von incurvy Plus Size"
    );
    assert!(!result.contains("Wir verwenden Cookies"), "{url}: not {}", "Wir verwenden Cookies");
    let url = "https://www.dw.com/en/uncork-the-mystery-of-germanys-fr%C3%BChburgunder/a-16863843";
    let result = load(url, xmloutput, formatting);
    assert!(
        result.contains("No grape variety invites as much intrigue"),
        "{url}: {}",
        "No grape variety invites as much intrigue"
    );
    assert!(result.contains("With just 0.9 hectares"), "{url}: {}", "With just 0.9 hectares");
    assert!(!result.contains("Related Subjects"), "{url}: not {}", "Related Subjects");
    assert!(!result.contains("Audios and videos on the topic"), "{url}: not {}", "Audios and videos on the topic");
    let url = "https://www.jolie.de/stars/adele-10-kilo-abgenommen-sie-zeigt-sich-schlanker-denn-je-200226.html";
    let result = load(url, xmloutput, formatting);
    assert!(
        result.contains("Adele feierte ausgelassen mit den Spice Girls"),
        "{url}: {}",
        "Adele feierte ausgelassen mit den Spice Girls"
    );
    assert!(result.contains("wie sich Adele weiterentwickelt."), "{url}: {}", "wie sich Adele weiterentwickelt.");
    assert!(!result.contains("Sommerzeit ist Urlaubszeit,"), "{url}: not {}", "Sommerzeit ist Urlaubszeit,");
    assert!(!result.contains("Lade weitere Inhalte"), "{url}: not {}", "Lade weitere Inhalte");
    let url = "https://www.speicherguide.de/digitalisierung/faktor-mensch/schwierige-gespraeche-so-gehts-24376.aspx";
    let result = load(url, xmloutput, formatting);
    assert!(result.contains("Konflikte mag keiner."), "{url}: {}", "Konflikte mag keiner.");
    assert!(result.contains("Gespräche meistern können."), "{url}: {}", "Gespräche meistern können.");
    assert!(!result.contains("Weiterführender Link"), "{url}: not {}", "Weiterführender Link");
    assert!(!result.contains("Flexible Wege in die"), "{url}: not {}", "Flexible Wege in die");
    assert!(!result.contains("Storage für den Mittelstand"), "{url}: not {}", "Storage für den Mittelstand");
    let url = "https://novalanalove.com/ear-candy/";
    let result = load(url, xmloutput, formatting);
    assert!(result.contains("Earcuff: Zoeca"), "{url}: {}", "Earcuff: Zoeca");
    assert!(result.contains("mit längeren Ohrringen (:"), "{url}: {}", "mit längeren Ohrringen (:");
    assert!(result.contains("Kreole: Stella Hoops"), "{url}: {}", "Kreole: Stella Hoops");
    assert!(!result.contains("Jetzt heißt es schnell sein:"), "{url}: not {}", "Jetzt heißt es schnell sein:");
    assert!(!result.contains("Diese Website speichert Cookies"), "{url}: not {}", "Diese Website speichert Cookies");
    assert!(!result.contains("VON Sina Giebel"), "{url}: not {}", "VON Sina Giebel");
    let url = "http://www.franziska-elea.de/2019/02/10/das-louis-vuitton-missgeschick/";
    let result = load(url, xmloutput, formatting);
    assert!(result.contains("Zuerst dachte ich, ich könnte das"), "{url}: {}", "Zuerst dachte ich, ich könnte das");
    assert!(result.contains("x Franzi"), "{url}: {}", "x Franzi");
    if !formatting {
        assert!(result.contains("Flauschjacke: Bershka"), "{url}: {}", "Flauschjacke: Bershka");
    } else {
        assert!(result.contains("Flauschjacke: **Bershka**"), "{url}: {}", "Flauschjacke: **Bershka**");
    }
    assert!(!result.contains("Palm Springs Mini (links)"), "{url}: not {}", "Palm Springs Mini (links)");
    assert!(!result.contains("Diese Website verwendet Akismet"), "{url}: not {}", "Diese Website verwendet Akismet");
    assert!(!result.contains("New York, New York"), "{url}: not {}", "New York, New York");
    let url = "https://www.gofeminin.de/abnehmen/wie-kann-ich-schnell-abnehmen-s1431651.html";
    let result = load(url, xmloutput, formatting);
    assert!(
        result.contains("Die Psyche spielt eine nicht unerhebliche Rolle"),
        "{url}: {}",
        "Die Psyche spielt eine nicht unerhebliche Rolle"
    );
    assert!(!result.contains("Sportskanone oder Sportmuffel"), "{url}: not {}", "Sportskanone oder Sportmuffel");
    assert!(!result.contains("PINNEN"), "{url}: not {}", "PINNEN");
    assert!(result.contains("2. Satt essen bei den Mahlzeiten"), "{url}: {}", "2. Satt essen bei den Mahlzeiten");
    assert!(!result.contains("Bringt die Kilos zum Purzeln!"), "{url}: not {}", "Bringt die Kilos zum Purzeln!");
    assert!(
        !result.contains("Crash-Diäten ziehen meist den Jojo-Effekt"),
        "{url}: not {}",
        "Crash-Diäten ziehen meist den Jojo-Effekt"
    );
    let url = "https://www.brigitte.de/liebe/persoenlichkeit/ikigai-macht-dich-sofort-gluecklicher--10972896.html";
    let result = load(url, xmloutput, formatting);
    assert!(result.contains("Glücks-Trend Konkurrenz"), "{url}: {}", "Glücks-Trend Konkurrenz");
    assert!(result.contains("Praktiziere Dankbarkeit"), "{url}: {}", "Praktiziere Dankbarkeit");
    assert!(result.contains("dein Ikigai schon gefunden?"), "{url}: {}", "dein Ikigai schon gefunden?");
    assert!(result.contains("14,90 Euro."), "{url}: {}", "14,90 Euro.");
    assert!(!result.contains("Neu in Liebe"), "{url}: not {}", "Neu in Liebe");
    assert!(!result.contains("Erfahre mehr"), "{url}: not {}", "Erfahre mehr");
    assert!(
        !result.contains("Erfahrung mit privater Arbeitsvermittlung?"),
        "{url}: not {}",
        "Erfahrung mit privater Arbeitsvermittlung?"
    );
    let url = "https://www.changelog.blog/zwischenbilanz-jan-kegelberg-ueber-tops-und-flops-bei-der-transformation-von-sportscheck/";
    let result = load(url, xmloutput, formatting);
    assert!(
        result.contains("Gibt es weitere Top-Maßnahmen für Multi-Channel?"),
        "{url}: {}",
        "Gibt es weitere Top-Maßnahmen für Multi-Channel?"
    );
    assert!(
        result.contains("Vielen Dank für das interessante Interview!"),
        "{url}: {}",
        "Vielen Dank für das interessante Interview!"
    );
    assert!(
        !result.contains("akzeptiere die Datenschutzbestimmungen"),
        "{url}: not {}",
        "akzeptiere die Datenschutzbestimmungen"
    );
    assert!(
        !result.contains("Diese Beiträge solltest du nicht verpassen"),
        "{url}: not {}",
        "Diese Beiträge solltest du nicht verpassen"
    );
    if !xmloutput {
        assert!(!result.contains("Annette Henkel"), "{url}: not {}", "Annette Henkel");
    }
    let url = "https://threatpost.com/android-ransomware-spreads-via-sex-simulation-game-links-on-reddit-sms/146774/";
    let result = load(url, xmloutput, formatting);
    assert!(
        result.contains("These messages include links to the ransomware"),
        "{url}: {}",
        "These messages include links to the ransomware"
    );
    assert!(
        result.contains("using novel techniques to exfiltrate data."),
        "{url}: {}",
        "using novel techniques to exfiltrate data."
    );
    assert!(!result.contains("Share this article:"), "{url}: not {}", "Share this article:");
    assert!(!result.contains("Write a comment"), "{url}: not {}", "Write a comment");
    assert!(
        !result.contains("Notify me when new comments are added."),
        "{url}: not {}",
        "Notify me when new comments are added."
    );
    assert!(!result.contains("uses Akismet to reduce spam."), "{url}: not {}", "uses Akismet to reduce spam.");
    let url = "https://www.vice.com/en_uk/article/d3avvm/the-amazon-is-on-fire-and-the-smoke-can-be-seen-from-space";
    let result = load(url, xmloutput, formatting);
    assert!(result.contains("Brazil went dark."), "{url}: {}", "Brazil went dark.");
    assert!(
        result.contains("the highest number of deforestation warnings.”"),
        "{url}: {}",
        "the highest number of deforestation warnings.”"
    );
    assert!(!result.contains("Tagged:"), "{url}: not {}", "Tagged:");
    assert!(!result.contains("to the VICE newsletter."), "{url}: not {}", "to the VICE newsletter.");
    assert!(!result.contains("Watch this next"), "{url}: not {}", "Watch this next");
    let url = "https://www.heise.de/newsticker/meldung/Lithium-aus-dem-Schredder-4451133.html";
    let result = load(url, xmloutput, formatting);
    assert!(result.contains("Die Ökobilanz von Elektroautos"), "{url}: {}", "Die Ökobilanz von Elektroautos");
    assert!(result.contains("Nur die Folie bleibt zurück"), "{url}: {}", "Nur die Folie bleibt zurück");
    assert!(!result.contains("Forum zum Thema:"), "{url}: not {}", "Forum zum Thema:");
    let url = "https://www.theverge.com/2019/7/3/20680681/ios-13-beta-3-facetime-attention-correction-eye-contact";
    let result = load(url, xmloutput, formatting);
    assert!(result.contains("Normally, video calls tend to"), "{url}: {}", "Normally, video calls tend to");
    assert!(result.contains("across both the eyes and nose."), "{url}: {}", "across both the eyes and nose.");
    assert!(result.contains("Added ARKit explanation and tweet."), "{url}: {}", "Added ARKit explanation and tweet.");
    assert!(
        !result.contains("Singapore’s public health program"),
        "{url}: not {}",
        "Singapore’s public health program"
    );
    assert!(
        !result.contains("Command Line delivers daily updates"),
        "{url}: not {}",
        "Command Line delivers daily updates"
    );
    let url = "https://crazy-julia.de/beauty-tipps-die-jede-braut-kennen-sollte/";
    let result = load(url, xmloutput, formatting);
    assert!(
        result.contains("in keinem Braut-Beauty-Programm fehlen darf?"),
        "{url}: {}",
        "in keinem Braut-Beauty-Programm fehlen darf?"
    );
    assert!(
        result.contains("nicht nur vor der Hochzeit ein absolutes Muss."),
        "{url}: {}",
        "nicht nur vor der Hochzeit ein absolutes Muss."
    );
    assert!(result.contains("Gesundes, glänzendes Haar"), "{url}: {}", "Gesundes, glänzendes Haar");
    assert!(!result.contains("Neue Wandbilder von Posterlounge"), "{url}: not {}", "Neue Wandbilder von Posterlounge");
    assert!(
        !result.contains("mit meinen Texten und mit meinen Gedanken."),
        "{url}: not {}",
        "mit meinen Texten und mit meinen Gedanken."
    );
    assert!(
        !result.contains("Erforderliche Felder sind mit * markiert."),
        "{url}: not {}",
        "Erforderliche Felder sind mit * markiert."
    );
    let url = "https://www.politische-bildung-brandenburg.de/themen/land-und-leute/homo-brandenburgensis";
    let result = load(url, xmloutput, formatting);
    assert!(
        result.contains("Stilles Rackern, statt lautem Deklamieren."),
        "{url}: {}",
        "Stilles Rackern, statt lautem Deklamieren."
    );
    assert!(result.contains("Watt jibt’s n hier zu lachen?"), "{url}: {}", "Watt jibt’s n hier zu lachen?");
    assert!(
        result.contains("Das Brandenbuch. Ein Land in Stichworten."),
        "{url}: {}",
        "Das Brandenbuch. Ein Land in Stichworten."
    );
    assert!(!result.contains("Bürgerbeteiligung"), "{url}: not {}", "Bürgerbeteiligung");
    assert!(!result.contains("Anmelden"), "{url}: not {}", "Anmelden");
    assert!(!result.contains("Foto: Timur"), "{url}: not {}", "Foto: Timur");
    assert!(!result.contains("Schlagworte"), "{url}: not {}", "Schlagworte");
    assert!(
        !result.contains("Zeilenumbrüche und Absätze werden automatisch erzeugt."),
        "{url}: not {}",
        "Zeilenumbrüche und Absätze werden automatisch erzeugt."
    );
    let url = "https://skateboardmsm.de/news/the-captains-quest-2017-contest-auf-schwimmender-miniramp-am-19-august-in-dormagen.html";
    let result = load(url, xmloutput, formatting);
    assert!(result.contains("Wakebeach 257"), "{url}: {}", "Wakebeach 257");
    assert!(result.contains("Be there or be square!"), "{url}: {}", "Be there or be square!");
    assert!(
        result.contains("Hier geht’s zur Facebook Veranstaltung"),
        "{url}: {}",
        "Hier geht’s zur Facebook Veranstaltung"
    );
    assert!(!result.contains("More from News"), "{url}: not {}", "More from News");
    assert!(!result.contains("von Redaktion MSM"), "{url}: not {}", "von Redaktion MSM");
    assert!(!result.contains("add yours."), "{url}: not {}", "add yours.");
    let url = "https://knowtechie.com/rocket-pass-4-in-rocket-league-brings-with-it-a-new-rally-inspired-car/";
    let result = load(url, xmloutput, formatting);
    assert!(
        result.contains("Rocket Pass 4 will begin at 10:00 a.m. PDT"),
        "{url}: {}",
        "Rocket Pass 4 will begin at 10:00 a.m. PDT"
    );
    assert!(result.contains("Holy shit, Mortal Kombat 11"), "{url}: {}", "Holy shit, Mortal Kombat 11");
    assert!(
        !result.contains("Let us know down below in the comments"),
        "{url}: not {}",
        "Let us know down below in the comments"
    );
    assert!(!result.contains("Related Topics"), "{url}: not {}", "Related Topics");
    assert!(
        !result.contains("You can keep up with me on Twitter"),
        "{url}: not {}",
        "You can keep up with me on Twitter"
    );
    assert!(
        !result.contains("Hit the track today with Mario Kart Tour"),
        "{url}: not {}",
        "Hit the track today with Mario Kart Tour"
    );
    let url = "https://en.wikipedia.org/wiki/T-distributed_stochastic_neighbor_embedding";
    let result = load(url, xmloutput, formatting);
    assert!(
        result.contains("Given a set of high-dimensional objects"),
        "{url}: {}",
        "Given a set of high-dimensional objects"
    );
    assert!(
        result.contains("Herein a heavy-tailed Student t-distribution"),
        "{url}: {}",
        "Herein a heavy-tailed Student t-distribution"
    );
    assert!(!result.contains("Categories:"), "{url}: not {}", "Categories:");
    assert!(!result.contains("Conditional random field"), "{url}: not {}", "Conditional random field");
    let url = "https://mixed.de/vrodo-deals-vr-taugliches-notebook-fuer-83215-euro-99-cent-leihfilme-bei-amazon-psvr/";
    let result = load(url, xmloutput, formatting);
    assert!(
        result.contains("Niedlicher Roboter-Spielkamerad: Anki Cozmo"),
        "{url}: {}",
        "Niedlicher Roboter-Spielkamerad: Anki Cozmo"
    );
    assert!(result.contains("Empfehlungen von Dennis:"), "{url}: {}", "Empfehlungen von Dennis:");
    assert!(!result.contains("Unterstütze unsere Arbeit"), "{url}: not {}", "Unterstütze unsere Arbeit");
    assert!(!result.contains("Deepfake-Hollywood"), "{url}: not {}", "Deepfake-Hollywood");
    assert!(!result.contains("Avengers"), "{url}: not {}", "Avengers");
    assert!(!result.contains("Katzenschreck"), "{url}: not {}", "Katzenschreck");
    let url = "http://www.spreeblick.com/blog/2006/07/29/aus-aus-alles-vorbei-habeck-macht-die-stahnke/";
    let result = load(url, xmloutput, formatting);
    assert!(result.contains("Hunderttausende von jungen Paaren"), "{url}: {}", "Hunderttausende von jungen Paaren");
    assert!(result.contains("wie flatterhaft das Mädl ist? :)"), "{url}: {}", "wie flatterhaft das Mädl ist? :)");
    assert!(!result.contains("Malte Welding"), "{url}: not {}", "Malte Welding");
    assert!(!result.contains("YouTube und die Alten"), "{url}: not {}", "YouTube und die Alten");
    assert!(!result.contains("Autokorrektur"), "{url}: not {}", "Autokorrektur");
    let url = "https://majkaswelt.com/top-5-fashion-must-haves-2018-werbung/";
    let result = load(url, xmloutput, formatting);
    assert!(result.contains("Rüschen und Volants."), "{url}: {}", "Rüschen und Volants.");
    assert!(result.contains("ihr jedes Jahr tragen könnt?"), "{url}: {}", "ihr jedes Jahr tragen könnt?");
    assert!(
        !result.contains("Das könnte dich auch interessieren"),
        "{url}: not {}",
        "Das könnte dich auch interessieren"
    );
    assert!(!result.contains("Catherine Classic Lac 602"), "{url}: not {}", "Catherine Classic Lac 602");
    let url = "https://erp-news.info/erp-interview-mit-um-digitale-assistenten-und-kuenstliche-intelligenz-ki/";
    let result = load(url, xmloutput, formatting);
    if !formatting {
        assert!(
            result.contains("Einblicke in die Vision zukünftiger Softwaregenerationen."),
            "{url}: {}",
            "Einblicke in die Vision zukünftiger Softwaregenerationen."
        );
    } else {
        assert!(
            result.contains("Einblicke in die **Vision zukünftiger Softwaregenerationen**.\n"),
            "{url}: {}",
            "Einblicke in die **Vision zukünftiger Softwaregenerationen**.\n"
        );
    }
    assert!(
        result.contains("Frage 4: Welche Rolle spielt Big Data in Bezug auf Assistenz-Systeme und KI?"),
        "{url}: {}",
        "Frage 4: Welche Rolle spielt Big Data in Bezug auf Assistenz-Systeme und KI?"
    );
    if !formatting {
        assert!(
            result.contains("von The unbelievable Machine Company (*um) zur Verfügung gestellt."),
            "{url}: {}",
            "von The unbelievable Machine Company (*um) zur Verfügung gestellt."
        );
    } else {
        assert!(
            result.contains("von **The unbelievable Machine Company (\\*um)** zur Verfügung gestellt.\n"),
            "{url}: {}",
            "von **The unbelievable Machine Company (\\*um)** zur Verfügung gestellt.\n"
        );
    }
    assert!(
        !result.contains("Matthias Weber ist ERP-Experte mit langjähriger Berufserfahrung."),
        "{url}: not {}",
        "Matthias Weber ist ERP-Experte mit langjähriger Berufserfahrung."
    );
    assert!(
        !result.contains("Die Top 5 digitalen Trends für den Mittelstand"),
        "{url}: not {}",
        "Die Top 5 digitalen Trends für den Mittelstand"
    );
    assert!(!result.contains(", leading edge,"), "{url}: not {}", ", leading edge,");
    let url = "https://boingboing.net/2013/07/19/hating-millennials-the-preju.html";
    let result = load(url, xmloutput, formatting);
    assert!(result.contains("Click through for the whole thing."), "{url}: {}", "Click through for the whole thing.");
    assert!(result.contains("The generation we love to dump on"), "{url}: {}", "The generation we love to dump on");
    assert!(!result.contains("GET THE BOING BOING NEWSLETTER"), "{url}: not {}", "GET THE BOING BOING NEWSLETTER");
    let url = "https://github.blog/2019-03-29-leader-spotlight-erin-spiceland/";
    let result = load(url, xmloutput, formatting);
    assert!(
        result.contains("Erin Spiceland is a Software Engineer for SpaceX."),
        "{url}: {}",
        "Erin Spiceland is a Software Engineer for SpaceX."
    );
    assert!(
        result.contains("make effective plans and goals for the future"),
        "{url}: {}",
        "make effective plans and goals for the future"
    );
    assert!(result.contains("looking forward to next?"), "{url}: {}", "looking forward to next?");
    assert!(result.contains("Research Consultant at Adelard LLP"), "{url}: {}", "Research Consultant at Adelard LLP");
    assert!(!result.contains("Related posts"), "{url}: not {}", "Related posts");
    assert!(!result.contains("Jeremy Epling"), "{url}: not {}", "Jeremy Epling");
    assert!(!result.contains("Missed the main event?"), "{url}: not {}", "Missed the main event?");
    assert!(!result.contains("Privacy"), "{url}: not {}", "Privacy");
    let url = "https://lady50plus.de/2019/06/19/sekre-mystery-bag/";
    let result = load(url, xmloutput, formatting);
    assert!(result.contains("ist eine echte Luxushandtasche"), "{url}: {}", "ist eine echte Luxushandtasche");
    assert!(
        result.contains("Insgesamt 160 weibliche „Designerinnen“"),
        "{url}: {}",
        "Insgesamt 160 weibliche „Designerinnen“"
    );
    assert!(result.contains("Sei herzlich gegrüßt"), "{url}: {}", "Sei herzlich gegrüßt");
    assert!(result.contains("Ein Mann alleine hätte niemals"), "{url}: {}", "Ein Mann alleine hätte niemals");
    assert!(!result.contains("Erforderliche Felder sind mit"), "{url}: not {}", "Erforderliche Felder sind mit");
    assert!(!result.contains("Benachrichtige mich"), "{url}: not {}", "Benachrichtige mich");
    assert!(
        !result.contains("Reisen ist meine große Leidenschaft"),
        "{url}: not {}",
        "Reisen ist meine große Leidenschaft"
    );
    assert!(!result.contains("Styling Tipps für Oktober"), "{url}: not {}", "Styling Tipps für Oktober");
    assert!(result.contains("in den Bann ziehen!"), "{url}: {}", "in den Bann ziehen!");
    let url = "https://www.sonntag-sachsen.de/emanuel-scobel-wird-thomanerchor-geschaeftsfuehrer";
    let result = load(url, xmloutput, formatting);
    assert!(result.contains("Neuer Geschäftsführender Leiter"), "{url}: {}", "Neuer Geschäftsführender Leiter");
    assert!(result.contains("nach Leipzig wechseln."), "{url}: {}", "nach Leipzig wechseln.");
    assert!(!result.contains("Mehr zum Thema"), "{url}: not {}", "Mehr zum Thema");
    assert!(
        !result.contains("Folgen Sie uns auf Facebook und Twitter"),
        "{url}: not {}",
        "Folgen Sie uns auf Facebook und Twitter"
    );
    assert!(!result.contains("Aktuelle Ausgabe"), "{url}: not {}", "Aktuelle Ausgabe");
    let url = "https://www.psl.eu/actualites/luniversite-psl-quand-les-grandes-ecoles-font-universite";
    let result = load(url, xmloutput, formatting);
    assert!(result.contains("Le décret n°2019-1130 validant"), "{url}: {}", "Le décret n°2019-1130 validant");
    assert!(result.contains("restructurant à cet effet »."), "{url}: {}", "restructurant à cet effet ».");
    assert!(!result.contains(" utilise des cookies pour"), "{url}: not {}", " utilise des cookies pour");
    assert!(!result.contains("En savoir plus"), "{url}: not {}", "En savoir plus");
    let url = "https://www.chip.de/test/Beef-Maker-von-Aldi-im-Test_154632771.html";
    let result = load(url, xmloutput, formatting);
    assert!(result.contains("Starke Hitze nur in der Mitte"), "{url}: {}", "Starke Hitze nur in der Mitte");
    assert!(result.contains("ca. 35,7×29,4 cm"), "{url}: {}", "ca. 35,7×29,4 cm");
    assert!(result.contains("Wir sind im Steak-Himmel!"), "{url}: {}", "Wir sind im Steak-Himmel!");
    assert!(!result.contains("Samsung Galaxy S10 128GB"), "{url}: not {}", "Samsung Galaxy S10 128GB");
    assert!(!result.contains("Für Links auf dieser Seite"), "{url}: not {}", "Für Links auf dieser Seite");
    let url = "http://www.sauvonsluniversite.fr/spip.php?article8532";
    let result = load(url, xmloutput, formatting);
    assert!(
        result.contains("L’AG Éducation Île-de-France inter-degrés"),
        "{url}: {}",
        "L’AG Éducation Île-de-France inter-degrés"
    );
    assert!(
        result.contains("Grève et mobilisation pour le climat"),
        "{url}: {}",
        "Grève et mobilisation pour le climat"
    );
    assert!(result.contains("suivi.reformes.blanquer@gmail.com"), "{url}: {}", "suivi.reformes.blanquer@gmail.com");
    assert!(!result.contains("Sauvons l’Université !"), "{url}: not {}", "Sauvons l’Université !");
    assert!(!result.contains("La semaine de SLU"), "{url}: not {}", "La semaine de SLU");
    let url = "https://www.spiegel.de/spiegel/print/d-161500790.html";
    let result = load(url, xmloutput, formatting);
    assert!(result.contains("Wie konnte es dazu kommen?"), "{url}: {}", "Wie konnte es dazu kommen?");
    assert!(
        result.contains("Die Geschichte beginnt am 26. Oktober"),
        "{url}: {}",
        "Die Geschichte beginnt am 26. Oktober"
    );
    assert!(result.contains("Es stützt seine Version."), "{url}: {}", "Es stützt seine Version.");
    assert!(!result.contains("und Vorteile sichern!"), "{url}: not {}", "und Vorteile sichern!");
    assert!(!result.contains("Verschickt"), "{url}: not {}", "Verschickt");
    assert!(
        !result.contains("Die digitale Welt der Nachrichten."),
        "{url}: not {}",
        "Die digitale Welt der Nachrichten."
    );
    assert!(
        !result.contains("Vervielfältigung nur mit Genehmigung"),
        "{url}: not {}",
        "Vervielfältigung nur mit Genehmigung"
    );
    let url = "https://lemire.me/blog/2019/08/02/json-parsing-simdjson-vs-json-for-modern-c/";
    let result = load(url, xmloutput, formatting);
    assert!(
        result.contains("I use a Skylake processor with GNU GCC 8.3."),
        "{url}: {}",
        "I use a Skylake processor with GNU GCC 8.3."
    );
    assert!(result.contains("gsoc-2018"), "{url}: {}", "gsoc-2018");
    assert!(result.contains("0.091 GB/s"), "{url}: {}", "0.091 GB/s");
    assert!(result.contains("version 0.2 on vcpkg."), "{url}: {}", "version 0.2 on vcpkg.");
    assert!(!result.contains("Leave a Reply"), "{url}: not {}", "Leave a Reply");
    assert!(!result.contains("Science and Technology links"), "{url}: not {}", "Science and Technology links");
    assert!(!result.contains("Proudly powered by WordPress"), "{url}: not {}", "Proudly powered by WordPress");
    let url =
        "https://www.zeit.de/mobilitaet/2020-01/zugverkehr-christian-lindner-hochgeschwindigkeitsstrecke-eu-kommission";
    let result = load(url, xmloutput, formatting);
    assert!(result.contains("36 Stunden."), "{url}: {}", "36 Stunden.");
    assert!(result.contains("Nationale Egoismen"), "{url}: {}", "Nationale Egoismen");
    assert!(result.contains("Deutschland kaum beschleunigt."), "{url}: {}", "Deutschland kaum beschleunigt.");
    assert!(!result.contains("Durchgehende Tickets fehlen"), "{url}: not {}", "Durchgehende Tickets fehlen");
    assert!(result.contains("geprägte Fehlentscheidung."), "{url}: {}", "geprägte Fehlentscheidung.");
    assert!(
        result.contains("horrende Preise für miserablen Service bezahlen?"),
        "{url}: {}",
        "horrende Preise für miserablen Service bezahlen?"
    );
    assert!(
        !result.contains("Bitte melden Sie sich an, um zu kommentieren."),
        "{url}: not {}",
        "Bitte melden Sie sich an, um zu kommentieren."
    );
    let url = "https://www.franceculture.fr/emissions/le-journal-des-idees/le-journal-des-idees-emission-du-mardi-14-janvier-2020";
    let result = load(url, xmloutput, formatting);
    assert!(result.contains("Performativité"), "{url}: {}", "Performativité");
    assert!(
        result.contains("Les individus productifs communiquent"),
        "{url}: {}",
        "Les individus productifs communiquent"
    );
    assert!(result.contains("de nos espoirs et de nos désirs."), "{url}: {}", "de nos espoirs et de nos désirs.");
    assert!(!result.contains("A la tribune je monterai"), "{url}: not {}", "A la tribune je monterai");
    assert!(!result.contains("À découvrir"), "{url}: not {}", "À découvrir");
    assert!(!result.contains("Le fil culture"), "{url}: not {}", "Le fil culture");
    let url = "https://wikimediafoundation.org/news/2020/01/15/access-to-wikipedia-restored-in-turkey-after-more-than-two-and-a-half-years/";
    let result = load(url, xmloutput, formatting);
    assert!(result.contains("as further access is restored."), "{url}: {}", "as further access is restored.");
    assert!(
        !result.contains("Read further in the pursuit of knowledge"),
        "{url}: not {}",
        "Read further in the pursuit of knowledge"
    );
    assert!(!result.contains("Here’s what that means."), "{url}: not {}", "Here’s what that means.");
    assert!(!result.contains("Stay up-to-date on our work."), "{url}: not {}", "Stay up-to-date on our work.");
    assert!(!result.contains("Photo credits"), "{url}: not {}", "Photo credits");
    let url = "https://www.reuters.com/article/us-awards-sag/parasite-scores-upset-at-sag-awards-boosting-oscar-chances-idUSKBN1ZI0EH";
    let result = load(url, xmloutput, formatting);
    assert!(!result.contains("4 Min Read"), "{url}: not {}", "4 Min Read");
    assert!(!result.contains("Factbox: Key winners"), "{url}: not {}", "Factbox: Key winners");
    assert!(result.contains("Despite an unknown cast,"), "{url}: {}", "Despite an unknown cast,");
    assert!(result.contains("Additional reporting by"), "{url}: {}", "Additional reporting by");
    let url = "https://vancouversun.com/technology/microsoft-moves-to-erase-its-carbon-footprint-from-the-atmosphere-in-climate-push/wcm/76e426d9-56de-40ad-9504-18d5101013d2";
    let result = load(url, xmloutput, formatting);
    assert!(result.contains("Microsoft Corp said on Thursday"), "{url}: {}", "Microsoft Corp said on Thursday");
    assert!(result.contains("Postmedia is committed"), "{url}: {}", "Postmedia is committed");
    assert!(!result.contains("I consent to receiving"), "{url}: not {}", "I consent to receiving");
    assert!(result.contains("It was not immediately clear if"), "{url}: {}", "It was not immediately clear if");
    assert!(!result.contains("turns CO2 into soap"), "{url}: not {}", "turns CO2 into soap");
    if !xmloutput {
        assert!(!result.contains("Reuters files"), "{url}: not {}", "Reuters files");
    }
}

fn pages() {
    let metadata = extract_metadata(
        page("http://blog.python.org/2016/12/python-360-is-now-available.html"),
        &MetadataOptions::default(),
    );
    assert_eq!(field(&metadata, "title"), json!("Python 3.6.0 is now available!"));
    assert_eq!(
        field(&metadata, "description"),
        json!(
            "Python 3.6.0 is now available! Python 3.6.0 is the newest major release of the Python language, and it contains many new features and opti..."
        )
    );
    assert_eq!(field(&metadata, "author"), json!("Ned Deily"));
    assert_eq!(field(&metadata, "url"), json!("http://blog.python.org/2016/12/python-360-is-now-available.html"));
    assert_eq!(field(&metadata, "sitename"), json!("blog.python.org"));
    let metadata = extract_metadata(
        page(
            "https://en.blog.wordpress.com/2019/06/19/want-to-see-a-more-diverse-wordpress-contributor-community-so-do-we/",
        ),
        &MetadataOptions::default(),
    );
    assert_eq!(
        field(&metadata, "title"),
        json!("Want to See a More Diverse WordPress Contributor Community? So Do We.")
    );
    assert_eq!(
        field(&metadata, "description"),
        json!(
            "More diverse speakers at WordCamps means a more diverse community contributing to WordPress — and that results in better software for everyone."
        )
    );
    assert_eq!(field(&metadata, "sitename"), json!("The WordPress.com Blog"));
    assert_eq!(
        field(&metadata, "url"),
        json!(
            "https://en.blog.wordpress.com/2019/06/19/want-to-see-a-more-diverse-wordpress-contributor-community-so-do-we/"
        )
    );
    let metadata = extract_metadata(page("https://creativecommons.org/about/"), &MetadataOptions::default());
    assert_eq!(field(&metadata, "title"), json!("What we do"));
    assert_eq!(
        field(&metadata, "description"),
        json!(
            "What is Creative Commons? Creative Commons helps you legally share your knowledge and creativity to build a more equitable, accessible, and innovative world. We unlock the full potential of the internet to drive a new era of development, growth and productivity. With a network of staff, board, and affiliates around the world, Creative Commons provides … Read More \"What we do\""
        )
    );
    assert_eq!(field(&metadata, "sitename"), json!("Creative Commons"));
    assert_eq!(field(&metadata, "url"), json!("https://creativecommons.org/about/"));
    let metadata =
        extract_metadata(page("https://www.creativecommons.at/faircoin-hackathon"), &MetadataOptions::default());
    assert_eq!(field(&metadata, "title"), json!("FairCoin hackathon beim Sommercamp"));
    let metadata = extract_metadata(
        page(
            "https://netzpolitik.org/2016/die-cider-connection-abmahnungen-gegen-nutzer-von-creative-commons-bildern/",
        ),
        &MetadataOptions::default(),
    );
    assert_eq!(
        field(&metadata, "title"),
        json!("Die Cider Connection: Abmahnungen gegen Nutzer von Creative-Commons-Bildern")
    );
    assert_eq!(field(&metadata, "author"), json!("Markus Reuter"));
    assert_eq!(
        field(&metadata, "description"),
        json!(
            "Seit Dezember 2015 verschickt eine Cider Connection zahlreiche Abmahnungen wegen fehlerhafter Creative-Commons-Referenzierungen. Wir haben recherchiert und legen jetzt das Netzwerk der Abmahner offen."
        )
    );
    assert_eq!(field(&metadata, "sitename"), json!("netzpolitik.org"));
    assert_eq!(
        field(&metadata, "url"),
        json!(
            "https://netzpolitik.org/2016/die-cider-connection-abmahnungen-gegen-nutzer-von-creative-commons-bildern/"
        )
    );
    let metadata =
        extract_metadata(page("https://www.befifty.de/home/2017/7/12/unter-uns-montauk"), &MetadataOptions::default());
    assert_eq!(field(&metadata, "title"), json!("Das vielleicht schönste Ende der Welt: Montauk"));
    assert_eq!(field(&metadata, "author"), json!("Beate Finken"));
    assert_eq!(
        field(&metadata, "description"),
        json!(
            "Ein Strand, ist ein Strand, ist ein Strand Ein Strand, ist ein Strand, ist ein Strand. Von wegen! In Italien ist alles wohl organisiert, Handtuch an Handtuch oder Liegestuhl an Liegestuhl. In der Karibik liegt man unter Palmen im Sand und in Marbella dominieren Beton und eine kerzengerade Promenade"
        )
    );
    assert_eq!(field(&metadata, "sitename"), json!("BeFifty"));
    assert_eq!(field(&metadata, "categories"), json!(["Travel", "Amerika"]));
    assert_eq!(field(&metadata, "url"), json!("https://www.befifty.de/home/2017/7/12/unter-uns-montauk"));
    let metadata = extract_metadata(page("https://www.soundofscience.fr/1927"), &MetadataOptions::default());
    assert_eq!(field(&metadata, "title"), json!("Une candidature collective à la présidence du HCERES"));
    assert_eq!(field(&metadata, "author"), json!("Martin Clavey"));
    assert!(
        field(&metadata, "description")
            .as_str()
            .unwrap_or("")
            .starts_with("En réaction à la candidature du conseiller recherche"),
        "metadata.description.startswith('En réaction à la candidature du conseiller recherche')"
    );
    assert_eq!(field(&metadata, "sitename"), json!("The Sound Of Science"));
    assert_eq!(field(&metadata, "categories"), json!(["Politique scientifique française"]));
    assert_eq!(field(&metadata, "tags"), json!(["évaluation", "HCERES"]));
    assert_eq!(field(&metadata, "url"), json!("https://www.soundofscience.fr/1927"));
    let metadata = extract_metadata(
        page("https://laviedesidees.fr/L-evaluation-et-les-listes-de.html"),
        &MetadataOptions::default(),
    );
    assert_eq!(field(&metadata, "title"), json!("L’évaluation et les listes de revues"));
    assert_eq!(field(&metadata, "author"), json!("Florence Audier"));
    assert!(
        field(&metadata, "description").as_str().unwrap_or("").starts_with("L'évaluation, et la place"),
        "metadata.description.startswith(\"L'évaluation, et la place\")"
    );
    assert_eq!(field(&metadata, "sitename"), json!("La Vie des idées"));
    assert_eq!(field(&metadata, "tags"), json!([]));
    assert_eq!(field(&metadata, "url"), json!("http://www.laviedesidees.fr/L-evaluation-et-les-listes-de.html"));
    let metadata = extract_metadata(
        page(
            "https://www.theguardian.com/education/2020/jan/20/thousands-of-uk-academics-treated-as-second-class-citizens",
        ),
        &MetadataOptions::default(),
    );
    assert_eq!(field(&metadata, "title"), json!("Thousands of UK academics 'treated as second-class citizens'"));
    assert_eq!(field(&metadata, "author"), json!("Richard Adams"));
    assert!(
        field(&metadata, "description")
            .as_str()
            .unwrap_or("")
            .starts_with("Report claims higher education institutions"),
        "metadata.description.startswith('Report claims higher education institutions')"
    );
    assert_eq!(field(&metadata, "sitename"), json!("the Guardian"));
    assert_eq!(field(&metadata, "categories"), json!(["Education"]));
    assert!(holds(&field(&metadata, "tags"), "Higher education"), "'Higher education' in metadata.tags");
    assert_eq!(
        field(&metadata, "url"),
        json!(
            "http://www.theguardian.com/education/2020/jan/20/thousands-of-uk-academics-treated-as-second-class-citizens"
        )
    );
    let metadata = extract_metadata(
        page("https://phys.org/news/2019-10-flint-flake-tool-partially-birch.html"),
        &MetadataOptions::default(),
    );
    assert_eq!(
        field(&metadata, "title"),
        json!("Flint flake tool partially covered by birch tar adds to evidence of Neanderthal complex thinking")
    );
    assert_eq!(field(&metadata, "author"), json!("Bob Yirka"));
    assert_eq!(
        field(&metadata, "description"),
        json!(
            "A team of researchers affiliated with several institutions in The Netherlands has found evidence in small a cutting tool of Neanderthals using birch tar. In their paper published in Proceedings of the National Academy of Sciences, the group describes the tool and what it revealed about Neanderthal technology."
        )
    );
    assert_eq!(field(&metadata, "sitename"), json!("Phys.org"));
    assert_eq!(
        field(&metadata, "tags"),
        json!([
            "Science",
            "Physics News",
            "Science news",
            "Technology News",
            "Physics",
            "Materials",
            "Nanotech",
            "Technology"
        ])
    );
    assert_eq!(field(&metadata, "url"), json!("https://phys.org/news/2019-10-flint-flake-tool-partially-birch.html"));
    let metadata = extract_metadata(
        page("https://gregoryszorc.com/blog/2020/01/13/mercurial%27s-journey-to-and-reflections-on-python-3/"),
        &MetadataOptions::default(),
    );
    assert_eq!(field(&metadata, "title"), json!("Mercurial's Journey to and Reflections on Python 3"));
    let metadata = extract_metadata(
        page("https://www.pluralsight.com/tech-blog/managing-python-environments/"),
        &MetadataOptions::default(),
    );
    assert_eq!(field(&metadata, "title"), json!("Managing Python Environments"));
    assert_eq!(field(&metadata, "author"), json!("John Walk"));
    assert!(
        field(&metadata, "description").as_str().unwrap_or("").starts_with("If you're not careful,"),
        "metadata.description.startswith(\"If you're not careful,\")"
    );
    assert_eq!(field(&metadata, "sitename"), json!("pluralsight.com"));
    assert_eq!(field(&metadata, "url"), json!("https://www.pluralsight.com/tech-blog/managing-python-environments/"));
    let url = "https://stackoverflow.blog/2020/01/20/what-is-rust-and-why-is-it-so-popular/";
    let metadata = extract_metadata(page(url), &MetadataOptions::default());
    assert_eq!(field(&metadata, "title"), json!("What is Rust and why is it so popular?"));
    assert_eq!(field(&metadata, "author"), json!("Jake Goulding"));
    assert_eq!(field(&metadata, "sitename"), json!("Stack Overflow Blog"));
    assert_eq!(field(&metadata, "categories"), json!(["Bulletin"]));
    assert_eq!(field(&metadata, "tags"), json!(["programming", "rust"]));
    assert_eq!(
        field(&metadata, "url"),
        json!("https://stackoverflow.blog/2020/01/20/what-is-rust-and-why-is-it-so-popular/")
    );
    let url = "https://www.dw.com/en/berlin-confronts-germanys-colonial-past-with-new-initiative/a-52060881";
    let metadata = extract_metadata(page(url), &MetadataOptions::default());
    assert!(
        holds(&field(&metadata, "title"), "Berlin confronts Germany's colonial past with new initiative"),
        "\"Berlin confronts Germany's colonial past with new initiative\" in metadata.title"
    );
    assert_eq!(field(&metadata, "author"), json!("Deutsche Welle"));
    assert_eq!(
        field(&metadata, "description"),
        json!(
            "The German capital has launched a five-year project to mark its part in European colonialism. Streets which still honor leaders who led the Reich's imperial expansion will be renamed — and some locals aren't happy."
        )
    );
    assert_eq!(field(&metadata, "sitename"), json!("DW.COM"));
    assert!(holds(&field(&metadata, "tags"), "Africa"), "'Africa' in metadata.tags");
    assert_eq!(
        field(&metadata, "url"),
        json!("https://www.dw.com/en/berlin-confronts-germanys-colonial-past-with-new-initiative/a-52060881")
    );
    let metadata = extract_metadata(
        page(
            "https://www.theplanetarypress.com/2020/01/management-of-intact-forestlands-by-indigenous-peoples-key-to-protecting-climate/",
        ),
        &MetadataOptions::default(),
    );
    assert!(
        field(&metadata, "title")
            .as_str()
            .unwrap_or("")
            .starts_with("Management of Intact Forestlands by Indigenous Peoples Key to Protecting Climate"),
        "metadata.title.startswith('Management of Intact Forestlands by Indigenous Peoples Key to Protecting Climate')"
    );
    assert_eq!(field(&metadata, "author"), json!("The Planetary Press"));
    assert_eq!(field(&metadata, "sitename"), json!("The Planetary Press"));
    assert!(holds(&field(&metadata, "categories"), "Climate"), "'Climate' in metadata.categories");
    assert_eq!(
        field(&metadata, "url"),
        json!(
            "https://www.theplanetarypress.com/2020/01/management-of-intact-forestlands-by-indigenous-peoples-key-to-protecting-climate/"
        )
    );
    let url = "https://wikimediafoundation.org/news/2020/01/15/access-to-wikipedia-restored-in-turkey-after-more-than-two-and-a-half-years/";
    let metadata = extract_metadata(page(url), &MetadataOptions::default());
    assert_eq!(
        field(&metadata, "title"),
        json!("Access to Wikipedia restored in Turkey after more than two and a half years")
    );
    assert_eq!(field(&metadata, "author"), json!("Wikimedia Foundation"));
    assert!(
        field(&metadata, "description").as_str().unwrap_or("").starts_with("Today, on Wikipedia’s 19th birthday"),
        "metadata.description.startswith('Today, on Wikipedia’s 19th birthday')"
    );
    assert_eq!(field(&metadata, "sitename"), json!("Wikimedia Foundation"));
    assert_eq!(
        field(&metadata, "url"),
        json!(
            "https://wikimediafoundation.org/news/2020/01/15/access-to-wikipedia-restored-in-turkey-after-more-than-two-and-a-half-years/"
        )
    );
    let url = "https://www.reuters.com/article/us-awards-sag/parasite-scores-upset-at-sag-awards-boosting-oscar-chances-idUSKBN1ZI0EH";
    let metadata = extract_metadata(page(url), &MetadataOptions::default());
    assert!(
        field(&metadata, "title")
            .as_str()
            .unwrap_or("")
            .ends_with("scores historic upset at SAG awards, boosting Oscar chances"),
        "metadata.title.endswith('scores historic upset at SAG awards, boosting Oscar chances')"
    );
    assert_eq!(field(&metadata, "author"), json!("Jill Serjeant"));
    assert_eq!(field(&metadata, "date"), json!("2020-01-20"));
    assert_eq!(field(&metadata, "sitename"), json!("Reuters"));
    assert!(
        field(&metadata, "categories")[0].as_str().unwrap_or("").contains("Media"),
        "'Media' in metadata.categories[0]"
    );
    assert_eq!(field(&metadata, "url"), json!("https://www.reuters.com/article/us-awards-sag-idUSKBN1ZI0EH"));
    let url = "https://www.nationalgeographic.co.uk/environment-and-conservation/2020/01/ravenous-wild-goats-ruled-island-over-century-now-its-being";
    let metadata = extract_metadata(page(url), &MetadataOptions::default());
    assert_eq!(
        field(&metadata, "title"),
        json!("Ravenous wild goats ruled this island for over a century. Now, it's being reborn.")
    );
    assert_eq!(field(&metadata, "author"), json!("Michael Hingston"));
    assert!(
        field(&metadata, "description")
            .as_str()
            .unwrap_or("")
            .starts_with("The rocky island of Redonda, once stripped of its flora and fauna"),
        "metadata.description.startswith('The rocky island of Redonda, once stripped of its flora and fauna')"
    );
    assert_eq!(field(&metadata, "sitename"), json!("National Geographic"));
    assert_eq!(field(&metadata, "categories"), json!(["Environment and Conservation"]));
    assert_eq!(
        field(&metadata, "url"),
        json!(
            "https://www.nationalgeographic.co.uk/environment-and-conservation/2020/01/ravenous-wild-goats-ruled-island-over-century-now-its-being"
        )
    );
    let url = "https://www.nature.com/articles/d41586-019-02790-3";
    let metadata = extract_metadata(page(url), &MetadataOptions::default());
    assert_eq!(field(&metadata, "title"), json!("Gigantic Chinese telescope opens to astronomers worldwide"));
    assert_eq!(field(&metadata, "author"), json!("Elizabeth Gibney"));
    assert_eq!(
        field(&metadata, "description"),
        json!("FAST has superior sensitivity to detect cosmic phenomena, including fast radio bursts and pulsars.")
    );
    assert_eq!(field(&metadata, "sitename"), json!("Nature Publishing Group"));
    assert!(holds(&field(&metadata, "categories"), "Exoplanets"), "'Exoplanets' in metadata.categories");
    assert_eq!(field(&metadata, "url"), json!("https://www.nature.com/articles/d41586-019-02790-3"));
    let url = "https://www.scmp.com/comment/opinion/article/3046526/taiwanese-president-tsai-ing-wens-political-playbook-should-be";
    let metadata = extract_metadata(page(url), &MetadataOptions::default());
    assert_eq!(field(&metadata, "title"), json!("Carrie Lam should study Tsai Ing-wen’s playbook"));
    assert_eq!(field(&metadata, "author"), json!("Alice Wu"));
    assert_eq!(
        field(&metadata, "url"),
        json!(
            "https://www.scmp.com/comment/opinion/article/3046526/taiwanese-president-tsai-ing-wens-political-playbook-should-be"
        )
    );
    let url = "https://www.faz.net/aktuell/wirtschaft/nutzerbasierte-abrechnung-musik-stars-fordern-neues-streaming-modell-16604622.html";
    let metadata = extract_metadata(page(url), &MetadataOptions::default());
    assert_eq!(
        field(&metadata, "title"),
        json!("Nutzerbasierte Abrechnung: Musik-Stars fordern neues Streaming-Modell")
    );
    assert!(holds(&field(&metadata, "author"), "Benjamin Fischer"), "'Benjamin Fischer' in metadata.author");
    assert_eq!(field(&metadata, "sitename"), json!("Frankfurter Allgemeine Zeitung"));
    assert_eq!(field(&metadata, "url"), json!("https://www.faz.net/1.6604622"));
    let url = "https://boingboing.net/2013/07/19/hating-millennials-the-preju.html";
    let metadata = extract_metadata(page(url), &MetadataOptions::default());
    assert_eq!(field(&metadata, "title"), json!("Hating Millennials - the prejudice you're allowed to boast about"));
    assert_eq!(field(&metadata, "author"), json!("Cory Doctorow"));
    assert_eq!(field(&metadata, "sitename"), json!("Boing Boing"));
    assert_eq!(field(&metadata, "url"), json!("https://boingboing.net/2013/07/19/hating-millennials-the-preju.html"));
    let url = "https://www.gofeminin.de/abnehmen/wie-kann-ich-schnell-abnehmen-s1431651.html";
    let metadata = extract_metadata(page(url), &MetadataOptions::default());
    assert_eq!(field(&metadata, "title"), json!("Wie kann ich schnell abnehmen? Der Schlachtplan zum Wunschgewicht"));
    assert_eq!(field(&metadata, "author"), json!("Diane Buckstegge"));
    assert_eq!(field(&metadata, "sitename"), json!("Gofeminin"));
    assert_eq!(
        field(&metadata, "url"),
        json!("https://www.gofeminin.de/abnehmen/wie-kann-ich-schnell-abnehmen-s1431651.html")
    );
    let url = "https://github.blog/2019-03-29-leader-spotlight-erin-spiceland/";
    let metadata = extract_metadata(page(url), &MetadataOptions::default());
    assert_eq!(field(&metadata, "title"), json!("Leader spotlight: Erin Spiceland"));
    assert_eq!(field(&metadata, "author"), json!("Jessica Rudder"));
    assert!(
        field(&metadata, "description").as_str().unwrap_or("").starts_with("We’re spending Women’s History"),
        "metadata.description.startswith('We’re spending Women’s History')"
    );
    assert_eq!(field(&metadata, "sitename"), json!("The GitHub Blog"));
    assert_eq!(field(&metadata, "categories"), json!(["Community"]));
    assert_eq!(field(&metadata, "url"), json!("https://github.blog/2019-03-29-leader-spotlight-erin-spiceland/"));
    let url = "https://www.spiegel.de/spiegel/print/d-161500790.html";
    let metadata = extract_metadata(page(url), &MetadataOptions::default());
    assert_eq!(field(&metadata, "title"), json!("Ein Albtraum"));
    let url = "https://www.salon.com/2020/01/10/despite-everything-u-s-emissions-dipped-in-2019_partner/";
    let metadata = extract_metadata(page(url), &MetadataOptions::default());
    assert_eq!(field(&metadata, "title"), json!("Despite everything, U.S. emissions dipped in 2019"));
    assert_eq!(field(&metadata, "author"), json!("Nathanael Johnson"));
    assert_eq!(field(&metadata, "sitename"), json!("Salon.com"));
    assert!(holds(&field(&metadata, "categories"), "Science & Health"), "'Science & Health' in metadata.categories");
    assert!(holds(&field(&metadata, "tags"), "Gas Industry"), "'Gas Industry' in metadata.tags");
    assert!(holds(&field(&metadata, "tags"), "coal emissions"), "'coal emissions' in metadata.tags");
    assert_eq!(
        field(&metadata, "url"),
        json!("https://www.salon.com/2020/01/10/despite-everything-u-s-emissions-dipped-in-2019_partner/")
    );
    let url = "https://www.ndr.de/nachrichten/info/16-Coronavirus-Update-Wir-brauchen-Abkuerzungen-bei-der-Impfstoffzulassung,podcastcoronavirus140.html";
    let corrected_url = "https://www.ndr.de/nachrichten/info/16-Coronavirus-Update-Wir-brauchen-Abkuerzungen-bei-der-Impfstoffzulassung,podcastcoronavirus140.html";
    let metadata = extract_metadata(page(url), &MetadataOptions::default());
    assert_eq!(field(&metadata, "url"), json!(corrected_url));
    assert!(holds(&field(&metadata, "author"), "Korinna Hennig"), "'Korinna Hennig' in metadata.author");
    assert!(
        field(&metadata, "tags")
            .as_array()
            .unwrap()
            .iter()
            .any(|tag| tag.as_str().unwrap_or("").contains("Ältere Menschen")),
        "'Ältere Menschen' in str(metadata.tags)"
    );
    let url = "https://www.mercurynews.com/2023/01/16/letters-1119/";
    let metadata = extract_metadata(load(url, true, false), &MetadataOptions::default());
    // the fork checks that extract_metadata returned at all; it always returns a document here
    let _ = metadata;
}

/// A tag column, a whole-page dump or a page's navigation is not taken for the story.
#[test]
fn test_text_of_links_to_other_pages_is_no_article() {
    // the first content frame is a column of links to other stories, the story is in a later one
    let text = load("https://www.theregister.com/2023/10/11/uk_us_data_bridge/", false, false);
    assert!(text.starts_with("What to expect when the UK-US Data Bridge comes into force this week"));
    assert!(!text.contains("OpenAI rolls out budget-priced"));
    // an edition notice: the baseline rescue would add the site's lists of recent stories
    let url = "https://arr.news/2026/11/27/157th-kingston-show-5-6-december-2026/";
    let text = common::extract_bytes(&page(url), |args| {
        args.url = Some(url.to_owned());
        args.record_id = Some("0000".to_owned());
        args.fast = false;
    });
    assert!(!text.unwrap_or_default().contains("137th Bridgetown Show"));
    // the story body is marked aria-hidden, the frame's other text is mostly markup indentation
    let text = load(
        "https://www.dailymail.co.uk/lifestyle/article-15678899/Can-natural-deodorant-pits-dry-tested-13-3-actually-worked.html",
        false,
        false,
    );
    assert!(text.contains("natural deodorants"));
    assert!(!text.contains("MOST READ IN DETAIL"));
}

/// McPherson mastheads: the rest of the story waits behind "Hold tight", a sidebar or a short lead
/// around it.
#[test]
fn test_story_behind_a_loading_notice() {
    let text = load("https://www.yarrawongachronicle.com.au/sport/pigeons-sign-key-forward/", false, false);
    assert!(text.starts_with("The Yarrawonga Pigeons are continuing to build towards the 2027 season"));
    assert!(!text.contains("Hold tight"));
    let text = load("https://www.sheppnews.com.au/property/house/", false, false);
    assert!(text.starts_with("At a glance:"));
    assert!(text.contains("Agent: Big River Real Estate"));
    assert!(!text.contains("Hold tight"));
}
