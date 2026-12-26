//! `hom3nfe webguards`: what a page from the web cannot do to the engine. Pages nested without
//! end, stylesheets that nest, grow or multiply without end, a selector that would take
//! exponential time, more selector work than any page needs: each must come back, run on a
//! thread with half the stack the board's layout thread has. And the selector matcher (which
//! gives up early where nothing can match) held to plain backtracking on random trees and
//! selectors.

use crate::css::{self, Panel};
use crate::html::{self, El, Node};

struct T {
    n: usize,
    bad: Vec<String>,
}

impl T {
    fn ok(&mut self, cond: bool, what: &str) {
        self.n += 1;
        if !cond {
            self.bad.push(what.to_string());
        }
    }
}

/// The deepest element of a parsed page (its root is 0).
fn depth(root: &El) -> usize {
    let mut best = 0;
    let mut stack: Vec<(&El, usize)> = vec![(root, 0)];
    while let Some((e, d)) = stack.pop() {
        best = best.max(d);
        for k in e.kids.iter() {
            if let Node::El(c) = k {
                stack.push((c, d + 1));
            }
        }
    }
    best
}

/// The first element with this tag, depth first.
fn find<'a>(root: &'a El, tag: &str) -> Option<&'a El> {
    let mut stack: Vec<&El> = vec![root];
    while let Some(e) = stack.pop() {
        if e.tag == tag {
            return Some(e);
        }
        for k in e.kids.iter().rev() {
            if let Node::El(c) = k {
                stack.push(c);
            }
        }
    }
    None
}

/// A page laid out as the window lays one out; true when it came back with a height.
fn lays_out(page: &str) -> bool {
    let doc = html::parse(page);
    let (_pic, total, _hits, _pinned) = crate::layout::render_page(&doc, crate::gfx::scr_w(), &[], crate::gfx::scr_h());
    total > 0
}

fn page(css: &str, body: &str) -> String {
    format!("<!DOCTYPE html><html><head><style>{}</style></head><body>{}</body></html>", css, body)
}

fn nested(open: &str, n: usize, inner: &str, close: &str) -> String {
    let mut s = String::with_capacity(n * (open.len() + close.len()) + inner.len());
    for _ in 0..n {
        s.push_str(open);
    }
    s.push_str(inner);
    for _ in 0..n {
        s.push_str(close);
    }
    s
}

fn pages(t: &mut T) {
    let deep = page("", &nested("<div>", 30000, "deep", "</div>"));
    let doc = html::parse(&deep);
    t.ok(depth(&doc.root) <= html::MAX_DEPTH + 1, &format!("30000 nested divs kept to {} deep (got {})", html::MAX_DEPTH, depth(&doc.root)));
    t.ok(lays_out(&deep), "30000 nested divs laid out");
    t.ok(lays_out(&page("", &format!("<p>{}</p>", nested("<span>", 5000, "x", "</span>")))), "5000 nested spans in a paragraph laid out");
    t.ok(lays_out(&page("", &"<table><tr><td>".repeat(3000))), "3000 tables nested in their cells, never closed, laid out");
    t.ok(lays_out(&page("", &"<ul><li>".repeat(3000))), "3000 nested lists, never closed, laid out");
    t.ok(lays_out(&page("", &format!("<svg width=\"100\" height=\"100\">{}</svg>", nested("<g>", 5000, "<rect width=\"10\" height=\"10\"/>", "</g>")))), "5000 nested SVG groups laid out");
    t.ok(lays_out(&page("", &"<font>".repeat(100000))), "100000 unclosed font tags laid out");
    // boxes sized by their content, each in the next: the work may grow with their number, not double
    // at every level (nor every row copy what is in it)
    for (what, css) in [("rows in rows", ".a{display:flex}"), ("boxes as wide as their content", ".a{display:flex;flex-wrap:wrap;width:fit-content;flex:0 0 5px}")] {
        let t0 = std::time::Instant::now();
        let ok = lays_out(&page(css, &nested("<div class=\"a\">", 250, "words", "</div>")));
        t.ok(ok && t0.elapsed().as_secs() < 6, &format!("250 {}, laid out in {} ms", what, t0.elapsed().as_millis()));
    }
    let attrs: String = (0..150000).map(|i| format!(" a{}=1", i)).collect();
    let doc = html::parse(&format!("<div{}>x</div>", attrs));
    let kept = find(&doc.root, "div").map(|d| d.attrs.len()).unwrap_or(0);
    t.ok(kept == html::MAX_ATTRS, &format!("150000 attributes on one element: {} kept (got {})", html::MAX_ATTRS, kept));
}

fn sheets(t: &mut T) {
    let panel = Panel { w: crate::gfx::scr_w() as f64, h: crate::gfx::scr_h() as f64 };
    let media = nested("@media screen{", 50000, "p{color:red}", "}");
    t.ok(css::parse_css(&media, 0, &panel).is_empty(), "@media nested 50000 deep: passed over below 16, read in linear time");
    let sup = nested("@supports (display:grid){", 3, "p{color:red}", "}");
    t.ok(css::parse_css(&sup, 0, &panel).len() == 1, "@supports nested 3 deep still read");
    t.ok(lays_out(&page(&media, "<p>media</p>")), "a page with that sheet laid out");
    let calc = format!("calc({}1px{})", "calc(".repeat(50000), ")".repeat(50001));
    t.ok(css::length(&calc, 16.0, 0.0, &panel).is_none(), "calc() nested 50000 deep refused, not recursed");
    t.ok(css::length(&format!("calc({}1px)", "-".repeat(100000)), 16.0, 0.0, &panel).is_none(), "100000 signs in a calc() refused");
    t.ok(css::length("calc((2px + 3px) * 2)", 16.0, 0.0, &panel) == Some(10.0), "an ordinary calc() still 10px");
    t.ok(lays_out(&page(&format!("p{{width:{}}}", calc), "<p>calc</p>")), "a page with that calc() laid out");
    let env = format!("{}1px{}", "env(a,".repeat(50000), ")".repeat(50000));
    t.ok(css::resolve_env(&env).is_none(), "env() nested 50000 deep refused");
    t.ok(css::resolve_env("env(safe-area-inset-top, 4px)").as_deref() == Some("4px"), "an ordinary env() still its fallback");
    // custom properties holding others ten times over, seven deep: 100 MB if let grow
    let mut vars: Vec<(String, String)> = vec![("--l0".to_string(), "xxxxxxxxxx".to_string())];
    for i in 1..8 {
        vars.push((format!("--l{}", i), vec![format!("var(--l{})", i - 1); 10].join(" ")));
    }
    t.ok(css::resolve_var("var(--l7)", &vars, 0).is_none(), "var() grown ten times over seven deep refused");
    t.ok(css::resolve_var("var(--l1)", &vars, 0).map(|v| v.len()) == Some(109), "an ordinary var() still resolved");
    let mut laughs = String::from(":root{--l0:xxxxxxxxxx;");
    for i in 1..8 {
        laughs.push_str(&format!("--l{}:{};", i, vec![format!("var(--l{})", i - 1); 10].join(" ")));
    }
    laughs.push_str("}p{font-family:var(--l7)}");
    t.ok(lays_out(&page(&laughs, "<p>laughs</p>")), "a page with that sheet laid out");
}

fn selectors(t: &mut T) {
    // x div div ... p over 256 nested divs: plain backtracking tries every way to place ten
    // divs among 256 ancestors (no end in sight); this gives up as soon as x cannot be found
    let doc = html::parse(&page("", &nested("<div>", 300, "<p>deep</p>", "</div>")));
    let dom = css::index(&doc.root);
    let sel = css::parse_selector("x div div div div div div div div div div p");
    let p = dom.nodes.iter().position(|r| r.tag == "p");
    let panel = Panel { w: crate::gfx::scr_w() as f64, h: crate::gfx::scr_h() as f64 };
    let _fresh = css::Styler::new(&[], &panel);
    let ok = match (sel, p) {
        (Some(s), Some(i)) => !css::matches(&dom, i, &s, s.parts.len() - 1),
        _ => false,
    };
    t.ok(ok && css::work() < 100_000, &format!("x div div div div div div div div div div p over 256 nested divs: no match, {} compound tests", css::work()));
    // more rules matching more elements than any page has: cut at the budget, the rest plain
    let rules: String = (0..12000).map(|i| format!("*:not(.c{}){{margin:{}px}}", i, i % 7)).collect();
    let doc = html::parse(&page(&rules, &"<span>s</span>".repeat(20000)));
    let dom = css::index(&doc.root);
    let sheets: Vec<String> = vec![rules];
    let st = css::Styler::new(&sheets, &panel);
    let _ = st.compute_all(&dom, &panel);
    t.ok(st.cut.get(), "12000 universal rules over 20000 elements: styles cut short at the budget");
}

/// Random trees and selectors: the matcher gives what plain backtracking gives, element by
/// element. Returns how many element and selector pairs were compared.
fn agree(t: &mut T) -> usize {
    let mut seed: u64 = 0x9e37_79b9_7f4a_7c15;
    let mut rnd = move |n: u64| -> u64 {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed % n
    };
    let tags = ["div", "p", "span", "a"];
    let classes = ["", " class=\"a\"", " class=\"b\"", " class=\"a b\""];
    let compounds = ["div", "p", "span", "a", "*", ".a", ".b", "div.a", "p.b", "span.a.b", "[title]", "a[title]"];
    let combs = [" ", " > ", " + ", " ~ "];
    let (mut compared, mut differ) = (0usize, 0usize);
    let mut first = String::new();
    for _ in 0..400 {
        // a tree: elements opened and closed at random, up to 14 deep
        let mut src = String::from("<html><body>");
        let mut open: Vec<&str> = Vec::new();
        for _ in 0..(20 + rnd(60)) {
            if !open.is_empty() && (rnd(3) == 0 || open.len() >= 14) {
                src.push_str(&format!("</{}>", open.pop().unwrap_or("div")));
            } else {
                let tg = tags[rnd(4) as usize];
                let title = if rnd(4) == 0 { " title=\"t\"" } else { "" };
                src.push_str(&format!("<{}{}{}>", tg, classes[rnd(4) as usize], title));
                open.push(tg);
            }
        }
        while let Some(tg) = open.pop() {
            src.push_str(&format!("</{}>", tg));
        }
        src.push_str("</body></html>");
        let doc = html::parse(&src);
        let dom = css::index(&doc.root);
        for _ in 0..30 {
            let n = 1 + rnd(5) as usize;
            let mut text = String::from(compounds[rnd(compounds.len() as u64) as usize]);
            for _ in 1..n {
                text.push_str(combs[rnd(4) as usize]);
                text.push_str(compounds[rnd(compounds.len() as u64) as usize]);
            }
            let Some(sel) = css::parse_selector(&text) else { continue };
            let last = sel.parts.len() - 1;
            for i in 0..dom.nodes.len() {
                compared += 1;
                if css::matches(&dom, i, &sel, last) != css::matches_plain(&dom, i, &sel, last) {
                    differ += 1;
                    if first.is_empty() {
                        first = format!("{} on element {} of {}", text, i, src);
                    }
                }
            }
        }
    }
    t.ok(differ == 0 && compared > 100_000, &format!("the matcher as plain backtracking: {} of {} differ (first: {})", differ, compared, first));
    compared
}

/// (checks, what failed, element and selector pairs compared), run on a thread with half the
/// stack the board's layout thread has.
pub fn run() -> (usize, Vec<String>, usize) {
    let h = std::thread::Builder::new().name("hom3-guards".to_string()).stack_size(4 * 1024 * 1024).spawn(|| {
        let mut t = T { n: 0, bad: Vec::new() };
        pages(&mut t);
        sheets(&mut t);
        selectors(&mut t);
        let n = agree(&mut t);
        (t.n, t.bad, n)
    });
    match h.map(|j| j.join()) {
        Ok(Ok(r)) => r,
        _ => (1, vec!["the checks' thread stopped".to_string()], 0),
    }
}
