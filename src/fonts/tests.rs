use std::sync::Mutex;

use super::*;
use crate::rendering::{DisplayItem, TextStyle};

/// Tuffy (public domain) cut down to a few letters, as Google Fonts serves it in both forms.
const PACKED: &[u8] = include_bytes!("tuffy.woff2");
const PLAIN: &[u8] = include_bytes!("tuffy.ttf");

fn table<'a>(tables: &'a [Table], tag: &[u8; 4]) -> &'a [u8] {
    &tables.iter().find(|(own, _)| own == tag).unwrap_or_else(|| panic!("no {}", String::from_utf8_lossy(tag))).1
}

type Glyph = (Vec<u8>, Vec<u16>, Vec<u8>, Vec<(bool, i32, i32)>);

/// Every glyph as bounds, contour ends, instructions and points.
fn glyphs(tables: &[Table]) -> Vec<Glyph> {
    let (glyf, loca) = (table(tables, b"glyf"), table(tables, b"loca"));
    let long = table(tables, b"head")[51] == 1;
    let offsets: Vec<usize> = if long {
        loca.chunks(4).map(|b| u32::from_be_bytes(b.try_into().unwrap()) as usize).collect()
    } else {
        loca.chunks(2).map(|b| u16::from_be_bytes(b.try_into().unwrap()) as usize * 2).collect()
    };
    let one = |pair: &[usize]| -> Result<Glyph> {
        let mut reader = Reader::new(&glyf[pair[0]..pair[1]]);
        if pair[0] == pair[1] {
            return Ok(Default::default());
        }
        let contours = reader.i16()?;
        let bounds = reader.bytes(8)?.to_vec();
        if contours < 0 {
            // The first part is enough: its flags, glyph and offsets.
            return Ok((bounds, Vec::new(), reader.bytes(6)?.to_vec(), Vec::new()));
        }
        let ends: Vec<u16> = (0..contours).map(|_| reader.u16()).collect::<Result<_>>()?;
        let size = reader.u16()? as usize;
        let program = reader.bytes(size)?.to_vec();
        let count = *ends.last().unwrap() as usize + 1;
        let mut flags = Vec::new();
        while flags.len() < count {
            let flag = reader.u8()?;
            let times = if flag & 8 != 0 { reader.u8()? } else { 0 };
            flags.extend(std::iter::repeat_n(flag, times as usize + 1));
        }
        let mut axis = |short: u8, same: u8| {
            let mut at = 0;
            flags
                .iter()
                .map(|flag| {
                    at += match (flag & short != 0, flag & same != 0) {
                        (true, true) => i32::from(reader.u8()?),
                        (true, false) => -i32::from(reader.u8()?),
                        (false, true) => 0,
                        (false, false) => i32::from(reader.i16()?),
                    };
                    Ok(at)
                })
                .collect::<Result<Vec<i32>>>()
        };
        let (xs, ys) = (axis(2, 16)?, axis(4, 32)?);
        Ok((bounds, ends, program, flags.iter().zip(xs).zip(ys).map(|((flag, x), y)| (flag & 1 != 0, x, y)).collect()))
    };
    offsets.windows(2).map(|pair| one(pair).unwrap()).collect()
}

#[test]
fn a_packed_font_unpacks_to_the_plain_one() {
    let packed = woff::woff2(PACKED, MAX_FONT_BYTES).unwrap();
    let plain = sfnt::tables(PLAIN).unwrap();
    assert_eq!(glyphs(&packed), glyphs(&plain));
    assert!(glyphs(&plain).iter().any(|glyph| glyph.3.len() > 10));
    assert_eq!(table(&packed, b"hmtx"), table(&plain, b"hmtx"));
    assert_eq!(sfnt::characters(&packed).unwrap(), sfnt::characters(&plain).unwrap());
}

struct Embedder(Mutex<Vec<(String, Vec<u8>)>>);

impl TextMeasure for Embedder {
    fn width(&self, text: &str, size: f32) -> f32 {
        text.chars().count() as f32 * size
    }

    fn width_styled(&self, text: &str, style: &TextStyle) -> f32 {
        let part = |piece: &Piece| piece.text.chars().count() as f32 * if piece.font.is_some() { 3.0 } else { 1.0 };
        pieces(text, &style.families, |_| false).iter().map(part).sum::<f32>() * style.size
    }

    fn add_font(&self, name: &str, data: Vec<u8>) -> bool {
        self.0.lock().unwrap().push((name.to_string(), data));
        true
    }
}

#[test]
fn a_font_goes_to_the_embedder_with_its_own_name_and_characters() {
    let embedder = Embedder(Mutex::default());
    let look = Look { weight: 700, italic: true, ranges: vec![(0x41, 0x60), (0x20, 0x20)] };
    let font = add(PACKED, &look, &embedder).unwrap();
    assert!(Arc::ptr_eq(&font, &add(PACKED, &look, &embedder).unwrap()));
    let given = embedder.0.lock().unwrap();
    assert_eq!(given.len(), 1);
    let tables = sfnt::tables(&given[0].1).unwrap();
    let codes: Vec<u32> = sfnt::characters(&tables).unwrap().iter().map(|c| c.0).collect();
    assert_eq!(codes, [0x20, 0x41, 0x42]);
    assert_eq!(table(&tables, b"OS/2")[4..6], 700u16.to_be_bytes());
    let name: Vec<u8> = font.name.encode_utf16().flat_map(u16::to_be_bytes).collect();
    assert!(table(&tables, b"name").windows(name.len()).any(|part| part == name));
    drop(given);

    let families = ["Missing".to_string(), font.name.clone(), "Arial".to_string()];
    let split = pieces("AB cA\u{301}한", &families, |family| family == "Arial");
    let shown: Vec<(bool, &str)> = split.iter().map(|piece| (piece.font.is_some(), piece.text.as_ref())).collect();
    assert_eq!(shown, [(true, "AB "), (false, "c"), (true, "A\u{301}"), (false, "한")]);
    assert_eq!(first_font(&families, |family| family == "Arial"), Some(font.name.as_str()));
    assert_eq!(first_font(&families, |family| family == "Missing"), None);
}

#[test]
fn old_fonts_no_page_has_make_room() {
    const MIB: usize = 1024 * 1024;
    let font = |turn: u64, size: usize| {
        let name = turn.to_string();
        (name.clone(), Arc::new(WebFont { name, covers: Vec::new(), size, turn }))
    };
    let mut fonts: HashMap<String, Arc<WebFont>> = [font(0, 90 * MIB), font(1, 10 * MIB), font(2, 10 * MIB), font(3, 10 * MIB)].into();
    let shown = Arc::clone(&fonts["0"]);
    assert_eq!(drop_idle(&mut fonts, 0), ["1"]);
    assert_eq!(drop_idle(&mut fonts, 25 * MIB), ["2"]);
    assert_eq!(drop_idle(&mut fonts, 100 * MIB), ["3"]);
    drop(shown);
    assert_eq!(drop_idle(&mut fonts, 0), ["0"]);
}

#[test]
fn characters_other_text_may_lack_are_kept_apart() {
    assert_eq!(moved('한' as u32), 0xf_0000 + '한' as u32);
    assert_eq!(moved(0x1f600), 0x10_f600);
    for c in ['A', 'é', 'Ж', 'ع', 'ह', '\u{e001}'] {
        assert_eq!(moved(c as u32), c as u32);
    }
}

#[test]
fn rules_are_read_with_their_files_ranges_and_weights() {
    let rule = FontFaceRule::parse(
        "font-family: 'My  Font'; src: url(a.eot); src: url(a.eot?#iefix) format('embedded-opentype'), local(\"My Font\"), url(\"data:font/woff2;base64,AA;,)\") format(\"woff2\"), url( b.woff ) format('woff'); font-weight: 200 900; font-style: oblique 10deg; unicode-range: U+0025-00FF, u+4??, U+20AC; font-display: swap",
    )
    .unwrap();
    assert_eq!(rule.family, "my  font");
    let sources: Vec<String> = rule.sources.iter().map(|source| format!("{source:?}")).collect();
    assert_eq!(sources, ["Local(\"My Font\")", "Url(\"data:font/woff2;base64,AA;,)\")", "Url(\"b.woff\")"]);
    assert_eq!((rule.weight, rule.italic), ((200, 900), true));
    assert_eq!(rule.ranges, [(0x25, 0xff), (0x400, 0x4ff), (0x20ac, 0x20ac)]);
    assert!(FontFaceRule::parse("font-family: x").is_none());
    assert!(FontFaceRule::parse("src: url(x)").is_none());
}

#[test]
fn broken_fonts_are_refused_or_made_whole() {
    struct Nobody;
    impl TextMeasure for Nobody {
        fn width(&self, _: &str, _: f32) -> f32 {
            0.0
        }
        fn add_font(&self, _: &str, data: Vec<u8>) -> bool {
            // What an embedder gets always reads again.
            let tables = sfnt::tables(&data).unwrap();
            sfnt::characters(&tables).unwrap();
            false
        }
    }
    let look = Look { weight: 400, italic: false, ranges: Vec::new() };
    let mut seed = 0x1234_5678u32;
    let mut random = move || {
        seed ^= seed << 13;
        seed ^= seed >> 17;
        seed ^= seed << 5;
        seed
    };
    for font in [PACKED, PLAIN] {
        for cut in 0..font.len() {
            let _ = add(&font[..cut], &look, &Nobody);
        }
        for _ in 0..3000 {
            let mut broken = font.to_vec();
            // Mostly in the headers, where the sizes are.
            let reach = if random() % 2 == 0 { broken.len() } else { 300 };
            for _ in 0..1 + random() % 4 {
                broken[random() as usize % reach] = random() as u8;
            }
            let _ = add(&broken, &look, &Nobody);
        }
    }
}

/// Serves Tuffy at every address ending in `.woff2`, to other sites only from `/open`.
async fn serve() -> String {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            let mut head = vec![0u8; 4096];
            let size = stream.read(&mut head).await.unwrap_or(0);
            let head = String::from_utf8_lossy(&head[..size]).to_string();
            let allow = if head.starts_with("GET /open") { "Access-Control-Allow-Origin: *\r\n" } else { "" };
            let status = if head.contains(".woff2") { "200 OK" } else { "404 Not Found" };
            let _ = stream.write_all(format!("HTTP/1.1 {status}\r\n{allow}Content-Length: {}\r\nConnection: close\r\n\r\n", PACKED.len()).as_bytes()).await;
            let _ = stream.write_all(PACKED).await;
            let _ = stream.shutdown().await;
        }
    });
    base
}

#[tokio::test]
async fn text_moves_to_a_web_font_once_it_loads() {
    let (site, other) = (serve().await, serve().await);
    let embedder = Arc::new(Embedder(Mutex::default()));
    let mut browser = crate::Browser::new(crate::BrowserConfig { headless: true, debug: false, enable_javascript: true }).unwrap();
    browser.set_text_measure(embedder.clone());
    let page = format!(
        "<style>@font-face {{ font-family: Own; src: url(missing.ttf), url(font.woff2) }}
         @font-face {{ font-family: Own; font-weight: 700; src: url(bold.woff2) }}
         @font-face {{ font-family: Unused; src: url(unused.woff2) }}
         @font-face {{ font-family: Closed; src: url({other}/closed.woff2) }}
         @font-face {{ font-family: Open; src: url({other}/open.woff2) }}
         span {{ font-size: 10px }}</style>
         <span id=a style='font-family: own'>ABx</span><br><span id=b style='font-family: Closed'>AB</span><br><span id=c style='font-family: Open'>AB</span>"
    );
    let (list, _) = browser.load_html(&page, &format!("{site}/page")).await.unwrap();
    let family = |list: &crate::rendering::DisplayList, text: &str| {
        list.items().iter().find_map(|item| if let DisplayItem::Text { content, style, .. } = item { (content == text).then(|| style.families.clone()) } else { None }).unwrap()
    };
    assert!(first_font(&family(&list, "ABx"), |_| false).is_none(), "the page shows before its fonts come");
    assert!(browser.load_fonts().await);
    let list = browser.reflow().unwrap();
    assert!(first_font(&family(&list, "ABx"), |_| false).is_some());
    let (tx, rx) = std::sync::mpsc::channel();
    browser.set_console_log_sender(tx);
    let width = |browser: &mut crate::Browser, id: &str| {
        browser.evaluate_script(&format!("console.log(document.getElementById('{id}').getBoundingClientRect().width)"), "test").unwrap();
        rx.try_iter().last().unwrap().1
    };
    assert_eq!(width(&mut browser, "a"), "70", "two letters of three are in the font");
    assert_eq!(width(&mut browser, "b"), "20", "the other site did not allow it");
    assert_eq!(width(&mut browser, "c"), "60");
    assert!(embedder.0.lock().unwrap().len() <= 1, "one file, unpacked once (here or by the test beside), and none that no text needs");
    assert!(!browser.load_fonts().await);
}

#[tokio::test]
async fn scripts_make_load_and_wait_for_fonts() {
    let site = serve().await;
    let mut browser = crate::Browser::new(crate::BrowserConfig { headless: true, debug: false, enable_javascript: true }).unwrap();
    browser.set_text_measure(Arc::new(Embedder(Mutex::default())));
    let page = "<style>@font-face { font-family: 'Sheet Font'; src: url(sheet.woff2); font-weight: 100 900 }</style><p id=p style='font: 10px Mine'><span>AB</span></p>";
    browser.load_html(page, &format!("{site}/page")).await.unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    browser.set_console_log_sender(tx);
    let script = "
        var set = document.fonts, width = function () { return document.querySelector('span').getBoundingClientRect().width; };
        var sheet = Array.from(set)[0], say = function (text) { console.log(text); };
        say(['size', set.size, sheet.family, sheet.weight, sheet.status, set.check('10px \"Sheet Font\"'), set.check('10px Nowhere'), set.status].join());
        set.addEventListener('loadingdone', function (event) { say('done ' + event.fontfaces.length); });
        set.ready.then(function (same) { say('ready ' + (same === set)); });
        set.load('italic bold 12px/2 \"Sheet Font\", Arial', 'A').then(function (faces) { say('sheet ' + faces.length + faces[0].status + (faces[0] === sheet)); });
        var mine = new FontFace('Mine', 'url(mine.woff2)', { style: 'normal' });
        say('mine ' + mine.status + set.has(mine) + width());
        mine.load().then(function (face) {
            say('loaded ' + (face === mine) + width());
            set.add(mine);
            say('added ' + set.has(mine) + set.size + width());
            var pen = document.createElement('canvas').getContext('2d');
            pen.font = '10px Mine';
            say('canvas ' + pen.measureText('AB').width);
            set.delete(mine);
            say('gone ' + set.size + width());
        });
        new FontFace('Lost', 'url(lost.ttf)').load().catch(function (error) { say('lost ' + error.name); });
        new FontFace('Bad', 'nothing').loaded.catch(function (error) { say('bad ' + error.name); });
        new FontFace('Bytes', new Uint8Array([1, 2, 3])).loaded.catch(function (error) { say('bytes ' + error.name); });
        try { set.load('nonsense').catch(function (error) { say('font ' + error.name); }); } catch (e) { say('thrown'); }
        try { set.add(sheet); } catch (error) { say('sheet ' + error.name); }";
    browser.evaluate_script(script, "test").unwrap();
    for _ in 0..60 {
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        browser.pump();
    }
    let mut said: Vec<String> = rx.try_iter().map(|(_, text)| text).collect();
    assert_eq!(said.remove(0), "size,1,Sheet Font,100 900,unloaded,false,true,loaded");
    for line in [
        "mine unloadedfalse20", "ready true", "sheet 1loadedtrue", "loaded true20", "added true260", "canvas 60", "gone 120", "lost NetworkError", "bad SyntaxError",
        "bytes NetworkError", "font SyntaxError", "sheet InvalidModificationError",
    ] {
        assert!(said.iter().any(|said| said == line), "no {line:?} in {said:#?}");
    }
    assert!(said.iter().any(|line| line.starts_with("done ")), "{said:#?}");
}
