use chrono::NaiveDate;
use gantt_core::Document;
use gantt_render::output::{pdf_bytes, png_bytes};
use gantt_render::scene::{paginate, single_image};
use gantt_render::{ChartOptions, PageSetup, Paper, PrintColumn};

fn d(m: u32, day: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(2026, m, day).unwrap()
}

/// A small but complete plan: phases, links, milestone, resources, baseline.
fn doc(extra_tasks: usize) -> Document {
    let mut md = String::from(
        "# Render test <&>\n\n## Tasks\n\n| ID | Outline Level | Name | Duration | Start | Predecessors | Resources | % Complete | Deadline |\n|--|--|--|--|--|--|--|--|--|\n\
         | 1 | 1 | Design & specs | | | | | | |\n\
         | 2 | 2 | Wireframes | 4 | 2026-11-16 | | Ada | 100 | |\n\
         | 3 | 2 | Visual design | 6 | | 2 | Grace | 40 | |\n\
         | 4 | 2 | Sign-off | 0 | | 3 | | | 2026-12-04 |\n\
         | 5 | 1 | Build | | | | | | |\n\
         | 6 | 2 | Frontend | 10 | | 4 | Linus | | |\n\
         | 7 | 2 | Backend | 8 | | 4SS+2 | Margaret [50%] | | |\n",
    );
    for i in 0..extra_tasks {
        md.push_str(&format!(
            "| {} | 2 | Extra task {i} | {} | | {} | | | |\n",
            8 + i,
            1 + i % 4,
            7 + i
        ));
    }
    let result = gantt_io::markdown::import(&md, "x", d(1, 1)).unwrap();
    assert!(result.warnings.is_empty(), "{:?}", result.warnings);
    let mut doc = Document::new(result.project);
    doc.set_baseline(0, "Baseline", d(11, 16)).unwrap();
    doc.set_duration(doc.project().tasks[2].id, 8).unwrap();
    doc
}

fn options() -> ChartOptions {
    ChartOptions {
        columns: PrintColumn::ALL.to_vec(),
        today: Some(d(11, 25)),
        ..ChartOptions::default()
    }
}

#[test]
fn single_image_renders_to_png() {
    let doc = doc(0);
    let page = single_image(&doc, &options(), 14.0);
    assert!(page.svg.contains("Render test &lt;&amp;&gt;"), "text is escaped");
    assert!(page.svg.contains("Visual design"));
    let png = png_bytes(&page, 2.0).unwrap();
    assert_eq!(&png[1..4], b"PNG");
    assert!(page.width > 500.0 && page.height > 150.0);
}

#[test]
fn fit_to_width_paginates_rows_only() {
    let doc = doc(150);
    let setup = PageSetup::paper(Paper::A4, true);
    let pages = paginate(&doc, &options(), &setup, d(12, 1));
    assert!(pages.len() >= 4, "{} pages", pages.len());
    for (i, p) in pages.iter().enumerate() {
        assert_eq!((p.width, p.height), (setup.width, setup.height));
        assert!(p.svg.contains(&format!("Page {} of {}", i + 1, pages.len())));
    }
    // Every task appears on exactly one page.
    let total: usize = pages.iter().map(|p| p.svg.matches("Extra task ").count()).sum();
    assert_eq!(total, 150);
}

#[test]
fn fixed_scale_continues_to_the_right() {
    let doc = doc(0);
    let setup = PageSetup {
        fit_width: false,
        pt_per_day: 30.0,
        ..PageSetup::paper(Paper::A4, false)
    };
    let pages = paginate(&doc, &options(), &setup, d(12, 1));
    assert!(
        pages.len() >= 2,
        "timeline should need several pages, got {}",
        pages.len()
    );
    // The grid repeats on every page.
    assert!(pages.iter().all(|p| p.svg.contains("Wireframes")));
}

#[test]
fn pdf_has_all_pages() {
    let doc = doc(60);
    let pages = paginate(&doc, &options(), &PageSetup::paper(Paper::Letter, true), d(12, 1));
    let pdf = pdf_bytes(&pages, "Render test").unwrap();
    assert!(pdf.starts_with(b"%PDF"));
    assert!(pdf.len() > 2000);
}

/// `HG_RENDER_OUT=<dir> cargo test -p gantt-render` writes sample files to look at.
#[test]
fn write_samples_when_asked() {
    let Ok(dir) = std::env::var("HG_RENDER_OUT") else {
        return;
    };
    let dir = std::path::PathBuf::from(dir);
    let doc = doc(40);
    let img = single_image(&doc, &options(), 12.0);
    std::fs::write(dir.join("chart.png"), png_bytes(&img, 2.0).unwrap()).unwrap();
    std::fs::write(dir.join("chart.svg"), &img.svg).unwrap();
    let pages = paginate(&doc, &options(), &PageSetup::paper(Paper::A4, true), d(12, 1));
    std::fs::write(dir.join("chart.pdf"), pdf_bytes(&pages, "Render test").unwrap()).unwrap();
    std::fs::write(dir.join("page1.png"), png_bytes(&pages[0], 1.5).unwrap()).unwrap();
}

#[test]
fn empty_project_renders_and_paginates() {
    let doc = Document::new(gantt_core::Project::new("Untitled project", d(12, 7)));
    let img = single_image(&doc, &options(), 12.0);
    assert_eq!(&png_bytes(&img, 1.0).unwrap()[1..4], b"PNG");
    for fit_width in [true, false] {
        let setup = PageSetup {
            fit_width,
            ..PageSetup::paper(Paper::A4, true)
        };
        let pages = paginate(&doc, &options(), &setup, d(12, 7));
        assert_eq!(pages.len(), 1);
        assert!(pdf_bytes(&pages, "Untitled project").unwrap().starts_with(b"%PDF"));
    }
}
