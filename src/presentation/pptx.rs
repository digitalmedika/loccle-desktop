use std::{
    collections::BTreeMap,
    fs::File,
    io::{Read, Write},
    path::Path,
};

use roxmltree::{Document, ParsingOptions};
use zip::{CompressionMethod, ZipArchive, ZipWriter, write::SimpleFileOptions};

use super::{
    BoxError, DeckTheme, MetricCard, PresentationSpec, SlideLayout, SlideSpec, ThemePalette,
};

const SLIDE_W: i64 = 12_192_000; // 13.333" (16:9 widescreen)
const SLIDE_H: i64 = 6_858_000; // 7.5"
const MARGIN_X: i64 = 731_520; // 0.8"
const CONTENT_W: i64 = SLIDE_W - MARGIN_X * 2;

const P_NS: &str = "http://schemas.openxmlformats.org/presentationml/2006/main";
const A_NS: &str = "http://schemas.openxmlformats.org/drawingml/2006/main";
const R_NS: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
const REL_NS: &str = "http://schemas.openxmlformats.org/package/2006/relationships";

pub(super) fn write_and_validate(
    spec: &PresentationSpec,
    file: &mut File,
    path: &Path,
) -> Result<(), BoxError> {
    let parts = build_package(spec);
    write_zip(&parts, file)?;
    file.flush()?;
    file.sync_all()?;
    validate_pptx(path, spec.slides.len())?;
    Ok(())
}

fn build_package(spec: &PresentationSpec) -> BTreeMap<String, Vec<u8>> {
    let palette = spec.theme.palette();
    let slide_count = spec.slides.len();
    let mut parts = BTreeMap::new();

    parts.insert(
        "[Content_Types].xml".into(),
        content_types_xml(slide_count).into_bytes(),
    );
    parts.insert("_rels/.rels".into(), root_rels_xml().into_bytes());
    parts.insert(
        "docProps/core.xml".into(),
        core_props_xml(&spec.title).into_bytes(),
    );
    parts.insert(
        "docProps/app.xml".into(),
        app_props_xml(slide_count).into_bytes(),
    );
    parts.insert(
        "ppt/presentation.xml".into(),
        presentation_xml(slide_count).into_bytes(),
    );
    parts.insert(
        "ppt/_rels/presentation.xml.rels".into(),
        presentation_rels_xml(slide_count).into_bytes(),
    );
    parts.insert("ppt/presProps.xml".into(), pres_props_xml().into_bytes());
    parts.insert("ppt/viewProps.xml".into(), view_props_xml().into_bytes());
    parts.insert(
        "ppt/tableStyles.xml".into(),
        table_styles_xml().into_bytes(),
    );
    parts.insert(
        "ppt/theme/theme1.xml".into(),
        theme_xml(spec.theme, &palette).into_bytes(),
    );
    parts.insert(
        "ppt/slideMasters/slideMaster1.xml".into(),
        slide_master_xml(&palette).into_bytes(),
    );
    parts.insert(
        "ppt/slideMasters/_rels/slideMaster1.xml.rels".into(),
        slide_master_rels_xml().into_bytes(),
    );
    parts.insert(
        "ppt/slideLayouts/slideLayout1.xml".into(),
        slide_layout_xml().into_bytes(),
    );
    parts.insert(
        "ppt/slideLayouts/_rels/slideLayout1.xml.rels".into(),
        slide_layout_rels_xml().into_bytes(),
    );

    for (idx, slide) in spec.slides.iter().enumerate() {
        let num = idx + 1;
        parts.insert(
            format!("ppt/slides/slide{num}.xml"),
            render_slide_xml(slide, &spec.title, num, slide_count, &palette).into_bytes(),
        );
        parts.insert(
            format!("ppt/slides/_rels/slide{num}.xml.rels"),
            slide_rels_xml().into_bytes(),
        );
    }

    parts
}

fn write_zip(parts: &BTreeMap<String, Vec<u8>>, file: &mut File) -> Result<(), BoxError> {
    let mut writer = ZipWriter::new(file);
    let options = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
    for (name, bytes) in parts {
        writer.start_file(name, options)?;
        writer.write_all(bytes)?;
    }
    writer.finish()?;
    Ok(())
}

pub(super) fn validate_pptx(path: &Path, expected_slides: usize) -> Result<(), BoxError> {
    let file = File::open(path)?;
    let mut archive = ZipArchive::new(file)?;
    let mut found_types = false;
    let mut found_slides = 0usize;

    for i in 0..archive.len() {
        let entry = archive.by_index(i)?;
        let name = entry.name()?.into_owned();
        if entry.enclosed_name().is_none() {
            return Err("Invalid archive entry in generated presentation.".into());
        }
        let mut bytes = Vec::new();
        entry.take(8_000_000).read_to_end(&mut bytes)?;
        if name.ends_with(".xml") || name.ends_with(".rels") {
            let text = std::str::from_utf8(&bytes)?;
            Document::parse_with_options(
                text,
                ParsingOptions {
                    nodes_limit: 200_000,
                    ..Default::default()
                },
            )?;
            if name == "[Content_Types].xml" {
                if !text.contains("presentationml.presentation.main+xml") {
                    return Err(
                        "Generated presentation is missing PresentationML content type.".into(),
                    );
                }
                found_types = true;
            }
            if name.starts_with("ppt/slides/slide") && name.ends_with(".xml") {
                found_slides += 1;
            }
        }
    }

    if !found_types {
        return Err("Generated presentation is missing [Content_Types].xml.".into());
    }
    if found_slides != expected_slides {
        return Err(format!(
            "Generated presentation slide count ({found_slides}) did not match expected ({expected_slides})."
        )
        .into());
    }
    Ok(())
}

fn xml_escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            other => out.push(other),
        }
    }
    out
}

fn content_types_xml(slide_count: usize) -> String {
    let mut slide_overrides = String::new();
    for i in 1..=slide_count {
        slide_overrides.push_str(&format!(
            r#"<Override PartName="/ppt/slides/slide{i}.xml" ContentType="application/vnd.openxmlformats-officedocument.presentationml.slide+xml"/>"#
        ));
    }
    format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
  <Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>
  <Default Extension="xml" ContentType="application/xml"/>
  <Override PartName="/ppt/presentation.xml" ContentType="application/vnd.openxmlformats-officedocument.presentationml.presentation.main+xml"/>
  <Override PartName="/ppt/slideMasters/slideMaster1.xml" ContentType="application/vnd.openxmlformats-officedocument.presentationml.slideMaster+xml"/>
  <Override PartName="/ppt/slideLayouts/slideLayout1.xml" ContentType="application/vnd.openxmlformats-officedocument.presentationml.slideLayout+xml"/>
  <Override PartName="/ppt/theme/theme1.xml" ContentType="application/vnd.openxmlformats-officedocument.theme+xml"/>
  <Override PartName="/ppt/presProps.xml" ContentType="application/vnd.openxmlformats-officedocument.presentationml.presProps+xml"/>
  <Override PartName="/ppt/viewProps.xml" ContentType="application/vnd.openxmlformats-officedocument.presentationml.viewProps+xml"/>
  <Override PartName="/ppt/tableStyles.xml" ContentType="application/vnd.openxmlformats-officedocument.presentationml.tableStyles+xml"/>
  <Override PartName="/docProps/core.xml" ContentType="application/vnd.openxmlformats-package.core-properties+xml"/>
  <Override PartName="/docProps/app.xml" ContentType="application/vnd.openxmlformats-officedocument.extended-properties+xml"/>
  {slide_overrides}
</Types>"#
    )
}

fn root_rels_xml() -> String {
    format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="{REL_NS}">
  <Relationship Id="rId1" Type="{R_NS}/officeDocument" Target="ppt/presentation.xml"/>
  <Relationship Id="rId2" Type="http://schemas.openxmlformats.org/package/2006/relationships/metadata/core-properties" Target="docProps/core.xml"/>
  <Relationship Id="rId3" Type="{R_NS}/extended-properties" Target="docProps/app.xml"/>
</Relationships>"#
    )
}

fn core_props_xml(title: &str) -> String {
    format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<cp:coreProperties xmlns:cp="http://schemas.openxmlformats.org/package/2006/metadata/core-properties" xmlns:dc="http://purl.org/dc/elements/1.1/">
  <dc:title>{}</dc:title>
  <dc:creator>Loccle Desktop</dc:creator>
</cp:coreProperties>"#,
        xml_escape(title)
    )
}

fn app_props_xml(slide_count: usize) -> String {
    format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Properties xmlns="http://schemas.openxmlformats.org/officeDocument/2006/extended-properties">
  <Application>Loccle Desktop</Application>
  <Slides>{slide_count}</Slides>
  <PresentationFormat>On-screen Show (16:9)</PresentationFormat>
</Properties>"#
    )
}

fn presentation_xml(slide_count: usize) -> String {
    let mut slides = String::new();
    for i in 0..slide_count {
        let sld_id = 256 + i;
        let rid = i + 5;
        slides.push_str(&format!(r#"<p:sldId id="{sld_id}" r:id="rId{rid}"/>"#));
    }
    format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<p:presentation xmlns:a="{A_NS}" xmlns:r="{R_NS}" xmlns:p="{P_NS}" saveSubsetFonts="1">
  <p:sldMasterIdLst>
    <p:sldMasterId id="2147483648" r:id="rId1"/>
  </p:sldMasterIdLst>
  <p:sldIdLst>{slides}</p:sldIdLst>
  <p:sldSz cx="{SLIDE_W}" cy="{SLIDE_H}"/>
  <p:notesSz cx="6858000" cy="9144000"/>
</p:presentation>"#
    )
}

fn presentation_rels_xml(slide_count: usize) -> String {
    let mut slide_rels = String::new();
    for i in 0..slide_count {
        let num = i + 1;
        let rid = i + 5;
        slide_rels.push_str(&format!(
            r#"<Relationship Id="rId{rid}" Type="{R_NS}/slide" Target="slides/slide{num}.xml"/>"#
        ));
    }
    format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="{REL_NS}">
  <Relationship Id="rId1" Type="{R_NS}/slideMaster" Target="slideMasters/slideMaster1.xml"/>
  <Relationship Id="rId2" Type="{R_NS}/presProps" Target="presProps.xml"/>
  <Relationship Id="rId3" Type="{R_NS}/viewProps" Target="viewProps.xml"/>
  <Relationship Id="rId4" Type="{R_NS}/tableStyles" Target="tableStyles.xml"/>
  {slide_rels}
</Relationships>"#
    )
}

fn pres_props_xml() -> String {
    format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<p:presentationPr xmlns:a="{A_NS}" xmlns:r="{R_NS}" xmlns:p="{P_NS}"/>"#
    )
}

fn view_props_xml() -> String {
    format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<p:viewPr xmlns:a="{A_NS}" xmlns:r="{R_NS}" xmlns:p="{P_NS}">
  <p:normalViewPr><p:restoredLeft sz="15620"/><p:restoredTop sz="94660"/></p:normalViewPr>
  <p:slideViewPr><p:cSldViewPr><p:cViewPr><p:scale><a:sx n="100" d="100"/><a:sy n="100" d="100"/></p:scale><p:origin x="0" y="0"/></p:cViewPr></p:cSldViewPr></p:slideViewPr>
</p:viewPr>"#
    )
}

fn table_styles_xml() -> String {
    format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<a:tblStyleLst xmlns:a="{A_NS}" def="{{5C22544A-7EE6-4342-B048-85BDC9FD1C3A}}"/>"#
    )
}

fn theme_xml(theme: DeckTheme, p: &ThemePalette) -> String {
    format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<a:theme xmlns:a="{A_NS}" name="Loccle {}">
  <a:themeElements>
    <a:clrScheme name="Loccle">
      <a:dk1><a:srgbClr val="{}"/></a:dk1>
      <a:lt1><a:srgbClr val="{}"/></a:lt1>
      <a:dk2><a:srgbClr val="{}"/></a:dk2>
      <a:lt2><a:srgbClr val="{}"/></a:lt2>
      <a:accent1><a:srgbClr val="{}"/></a:accent1>
      <a:accent2><a:srgbClr val="{}"/></a:accent2>
      <a:accent3><a:srgbClr val="10B981"/></a:accent3>
      <a:accent4><a:srgbClr val="F59E0B"/></a:accent4>
      <a:accent5><a:srgbClr val="3B82F6"/></a:accent5>
      <a:accent6><a:srgbClr val="EC4899"/></a:accent6>
      <a:hlink><a:srgbClr val="{}"/></a:hlink>
      <a:folHlink><a:srgbClr val="{}"/></a:folHlink>
    </a:clrScheme>
    <a:fontScheme name="Loccle">
      <a:majorFont><a:latin typeface="Calibri"/><a:ea typeface=""/><a:cs typeface=""/></a:majorFont>
      <a:minorFont><a:latin typeface="Calibri"/><a:ea typeface=""/><a:cs typeface=""/></a:minorFont>
    </a:fontScheme>
    <a:fmtScheme name="Loccle">
      <a:fillStyleLst>
        <a:solidFill><a:schemeClr val="phClr"/></a:solidFill>
        <a:solidFill><a:schemeClr val="phClr"/></a:solidFill>
        <a:solidFill><a:schemeClr val="phClr"/></a:solidFill>
      </a:fillStyleLst>
      <a:lnStyleLst>
        <a:ln w="9525"><a:solidFill><a:schemeClr val="phClr"/></a:solidFill></a:ln>
        <a:ln w="19050"><a:solidFill><a:schemeClr val="phClr"/></a:solidFill></a:ln>
        <a:ln w="28575"><a:solidFill><a:schemeClr val="phClr"/></a:solidFill></a:ln>
      </a:lnStyleLst>
      <a:effectStyleLst>
        <a:effectStyle><a:effectLst/></a:effectStyle>
        <a:effectStyle><a:effectLst/></a:effectStyle>
        <a:effectStyle><a:effectLst/></a:effectStyle>
      </a:effectStyleLst>
      <a:bgFillStyleLst>
        <a:solidFill><a:schemeClr val="phClr"/></a:solidFill>
        <a:solidFill><a:schemeClr val="phClr"/></a:solidFill>
        <a:solidFill><a:schemeClr val="phClr"/></a:solidFill>
      </a:bgFillStyleLst>
    </a:fmtScheme>
  </a:themeElements>
</a:theme>"#,
        theme.label(),
        p.ink,
        p.bg,
        p.muted,
        p.card_bg,
        p.accent,
        p.accent_soft,
        p.accent,
        p.muted,
    )
}

fn slide_master_xml(p: &ThemePalette) -> String {
    format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<p:sldMaster xmlns:a="{A_NS}" xmlns:r="{R_NS}" xmlns:p="{P_NS}">
  <p:cSld>
    <p:bg><p:bgPr><a:solidFill><a:srgbClr val="{}"/></a:solidFill><a:effectLst/></p:bgPr></p:bg>
    <p:spTree>
      <p:nvGrpSpPr><p:cNvPr id="1" name=""/><p:cNvGrpSpPr/><p:nvPr/></p:nvGrpSpPr>
      <p:grpSpPr><a:xfrm><a:off x="0" y="0"/><a:ext cx="0" cy="0"/><a:chOff x="0" y="0"/><a:chExt cx="0" cy="0"/></a:xfrm></p:grpSpPr>
    </p:spTree>
  </p:cSld>
  <p:clrMap bg1="lt1" tx1="dk1" bg2="lt2" tx2="dk2" accent1="accent1" accent2="accent2" accent3="accent3" accent4="accent4" accent5="accent5" accent6="accent6" hlink="hlink" folHlink="folHlink"/>
  <p:sldLayoutIdLst><p:sldLayoutId id="2147483649" r:id="rId1"/></p:sldLayoutIdLst>
</p:sldMaster>"#,
        p.bg
    )
}

fn slide_master_rels_xml() -> String {
    format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="{REL_NS}">
  <Relationship Id="rId1" Type="{R_NS}/slideLayout" Target="../slideLayouts/slideLayout1.xml"/>
  <Relationship Id="rId2" Type="{R_NS}/theme" Target="../theme/theme1.xml"/>
</Relationships>"#
    )
}

fn slide_layout_xml() -> String {
    format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<p:sldLayout xmlns:a="{A_NS}" xmlns:r="{R_NS}" xmlns:p="{P_NS}" type="blank" preserve="1">
  <p:cSld name="Blank">
    <p:spTree>
      <p:nvGrpSpPr><p:cNvPr id="1" name=""/><p:cNvGrpSpPr/><p:nvPr/></p:nvGrpSpPr>
      <p:grpSpPr><a:xfrm><a:off x="0" y="0"/><a:ext cx="0" cy="0"/><a:chOff x="0" y="0"/><a:chExt cx="0" cy="0"/></a:xfrm></p:grpSpPr>
    </p:spTree>
  </p:cSld>
  <p:clrMapOvr><a:masterClrMapping/></p:clrMapOvr>
</p:sldLayout>"#
    )
}

fn slide_layout_rels_xml() -> String {
    format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="{REL_NS}">
  <Relationship Id="rId1" Type="{R_NS}/slideMaster" Target="../slideMasters/slideMaster1.xml"/>
</Relationships>"#
    )
}

fn slide_rels_xml() -> String {
    format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="{REL_NS}">
  <Relationship Id="rId1" Type="{R_NS}/slideLayout" Target="../slideLayouts/slideLayout1.xml"/>
</Relationships>"#
    )
}

struct ShapeBuilder {
    next_id: u32,
    xml: String,
}

impl ShapeBuilder {
    fn new() -> Self {
        Self {
            next_id: 2,
            xml: String::new(),
        }
    }

    fn alloc_id(&mut self) -> u32 {
        let id = self.next_id;
        self.next_id += 1;
        id
    }

    #[allow(clippy::too_many_arguments)]
    fn rect(
        &mut self,
        x: i64,
        y: i64,
        cx: i64,
        cy: i64,
        fill_hex: &str,
        rounded: bool,
        border: Option<&str>,
    ) {
        let id = self.alloc_id();
        let geom = if rounded { "roundRect" } else { "rect" };
        let ln = match border {
            Some(color) => format!(
                r#"<a:ln w="12700"><a:solidFill><a:srgbClr val="{color}"/></a:solidFill></a:ln>"#
            ),
            None => "<a:ln><a:noFill/></a:ln>".to_owned(),
        };
        self.xml.push_str(&format!(
            r#"<p:sp>
  <p:nvSpPr><p:cNvPr id="{id}" name="Shape {id}"/><p:cNvSpPr/><p:nvPr/></p:nvSpPr>
  <p:spPr>
    <a:xfrm><a:off x="{x}" y="{y}"/><a:ext cx="{cx}" cy="{cy}"/></a:xfrm>
    <a:prstGeom prst="{geom}"><a:avLst/></a:prstGeom>
    <a:solidFill><a:srgbClr val="{fill_hex}"/></a:solidFill>
    {ln}
  </p:spPr>
</p:sp>"#
        ));
    }

    #[allow(clippy::too_many_arguments)]
    fn text_box(&mut self, x: i64, y: i64, cx: i64, cy: i64, paragraphs_xml: &str, anchor: &str) {
        let id = self.alloc_id();
        self.xml.push_str(&format!(
            r#"<p:sp>
  <p:nvSpPr><p:cNvPr id="{id}" name="Text {id}"/><p:cNvSpPr txBox="1"/><p:nvPr/></p:nvSpPr>
  <p:spPr>
    <a:xfrm><a:off x="{x}" y="{y}"/><a:ext cx="{cx}" cy="{cy}"/></a:xfrm>
    <a:prstGeom prst="rect"><a:avLst/></a:prstGeom>
    <a:noFill/>
    <a:ln><a:noFill/></a:ln>
  </p:spPr>
  <p:txBody>
    <a:bodyPr wrap="square" lIns="72000" tIns="45720" rIns="72000" bIns="45720" anchor="{anchor}"/>
    <a:lstStyle/>
    {paragraphs_xml}
  </p:txBody>
</p:sp>"#
        ));
    }
}

fn paragraph(
    text: &str,
    size_pt: u32,
    bold: bool,
    color: &str,
    align: &str,
    space_before_pt: u32,
) -> String {
    let sz = size_pt * 100;
    let b = if bold { "1" } else { "0" };
    let spc = if space_before_pt > 0 {
        format!(
            r#"<a:spcBef><a:spcPts val="{}"/></a:spcBef>"#,
            space_before_pt * 100
        )
    } else {
        String::new()
    };
    let mut out = String::new();
    for (idx, line) in text.split('\n').enumerate() {
        let before = if idx == 0 { spc.as_str() } else { "" };
        out.push_str(&format!(
            r#"<a:p><a:pPr algn="{align}">{before}</a:pPr><a:r><a:rPr lang="en-US" sz="{sz}" b="{b}" dirty="0"><a:solidFill><a:srgbClr val="{color}"/></a:solidFill><a:latin typeface="Calibri"/></a:rPr><a:t>{}</a:t></a:r></a:p>"#,
            xml_escape(line)
        ));
    }
    out
}

fn bullet_paragraphs(items: &[String], size_pt: u32, color: &str, bullet_color: &str) -> String {
    let sz = size_pt * 100;
    let mut out = String::new();
    for item in items {
        out.push_str(&format!(
            r#"<a:p><a:pPr marL="300000" indent="-220000" algn="l"><a:spcBef><a:spcPts val="1000"/></a:spcBef><a:buClr><a:srgbClr val="{bullet_color}"/></a:buClr><a:buChar char="•"/></a:pPr><a:r><a:rPr lang="en-US" sz="{sz}" b="0" dirty="0"><a:solidFill><a:srgbClr val="{color}"/></a:solidFill><a:latin typeface="Calibri"/></a:rPr><a:t>{}</a:t></a:r></a:p>"#,
            xml_escape(item.trim())
        ));
    }
    out
}

fn render_slide_xml(
    slide: &SlideSpec,
    deck_title: &str,
    slide_num: usize,
    total_slides: usize,
    p: &ThemePalette,
) -> String {
    let mut b = ShapeBuilder::new();
    let is_section = slide.layout == SlideLayout::Section;
    let bg = if is_section { p.accent } else { p.bg };

    match slide.layout {
        SlideLayout::Title => {
            // Left vertical accent stripe
            b.rect(0, 0, 274_320, SLIDE_H, p.accent, false, None);
            // Decorative pill tag above title
            b.rect(
                MARGIN_X + 180_000,
                1_550_000,
                1_100_000,
                91_440,
                p.accent,
                true,
                None,
            );
            let title_p = paragraph(&slide.title, 44, true, p.ink, "l", 0);
            b.text_box(
                MARGIN_X + 180_000,
                1_820_000,
                CONTENT_W - 240_000,
                1_950_000,
                &title_p,
                "t",
            );
            if let Some(sub) = slide
                .subtitle
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                let sub_p = paragraph(sub, 20, false, p.muted, "l", 0);
                b.text_box(
                    MARGIN_X + 180_000,
                    3_820_000,
                    CONTENT_W - 400_000,
                    1_200_000,
                    &sub_p,
                    "t",
                );
            }
            if let Some(footer) = slide
                .footer
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                let foot_p = paragraph(footer, 13, false, p.muted, "l", 0);
                b.text_box(
                    MARGIN_X + 180_000,
                    SLIDE_H - 900_000,
                    CONTENT_W - 240_000,
                    420_000,
                    &foot_p,
                    "b",
                );
            }
        }
        SlideLayout::Section => {
            b.rect(
                MARGIN_X,
                2_200_000,
                1_050_000,
                82_000,
                p.on_accent,
                true,
                None,
            );
            let title_p = paragraph(&slide.title, 40, true, p.on_accent, "l", 0);
            b.text_box(MARGIN_X, 2_450_000, CONTENT_W, 1_600_000, &title_p, "t");
            if let Some(sub) = slide
                .subtitle
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                let sub_p = paragraph(sub, 19, false, p.accent_soft, "l", 0);
                b.text_box(
                    MARGIN_X,
                    4_150_000,
                    CONTENT_W - 600_000,
                    1_100_000,
                    &sub_p,
                    "t",
                );
            }
            let num_p = paragraph(
                &format!("{slide_num} / {total_slides}"),
                11,
                false,
                p.accent_soft,
                "r",
                0,
            );
            b.text_box(
                SLIDE_W - MARGIN_X - 1_200_000,
                SLIDE_H - 520_000,
                1_200_000,
                320_000,
                &num_p,
                "b",
            );
        }
        SlideLayout::Bullets => {
            add_chrome(&mut b, slide, deck_title, slide_num, total_slides, p);
            let body_y = if slide
                .subtitle
                .as_deref()
                .is_some_and(|s| !s.trim().is_empty())
            {
                1_920_000
            } else {
                1_580_000
            };
            let body_h = SLIDE_H - body_y - 720_000;
            b.rect(
                MARGIN_X,
                body_y,
                CONTENT_W,
                body_h,
                p.card_bg,
                true,
                Some(p.border),
            );
            let font_pt = if slide.bullets.len() >= 7 { 16 } else { 19 };
            let bullets = bullet_paragraphs(&slide.bullets, font_pt, p.ink, p.accent);
            b.text_box(
                MARGIN_X + 260_000,
                body_y + 180_000,
                CONTENT_W - 520_000,
                body_h - 320_000,
                &bullets,
                "t",
            );
        }
        SlideLayout::TwoColumn => {
            add_chrome(&mut b, slide, deck_title, slide_num, total_slides, p);
            let col_y = if slide
                .subtitle
                .as_deref()
                .is_some_and(|s| !s.trim().is_empty())
            {
                1_920_000
            } else {
                1_580_000
            };
            let col_h = SLIDE_H - col_y - 720_000;
            let gap = 360_000;
            let col_w = (CONTENT_W - gap) / 2;

            let render_col =
                |b: &mut ShapeBuilder, x: i64, heading: Option<&str>, items: &[String]| {
                    b.rect(x, col_y, col_w, col_h, p.card_bg, true, Some(p.border));
                    b.rect(x, col_y, col_w, 72_000, p.accent, false, None);
                    let mut text_y = col_y + 180_000;
                    if let Some(h) = heading.map(str::trim).filter(|s| !s.is_empty()) {
                        let hp = paragraph(h, 20, true, p.accent, "l", 0);
                        b.text_box(x + 220_000, text_y, col_w - 440_000, 480_000, &hp, "t");
                        text_y += 500_000;
                    }
                    let font_pt = if items.len() >= 6 { 15 } else { 17 };
                    let bp = bullet_paragraphs(items, font_pt, p.ink, p.accent);
                    b.text_box(
                        x + 220_000,
                        text_y,
                        col_w - 440_000,
                        (col_y + col_h - text_y - 160_000).max(400_000),
                        &bp,
                        "t",
                    );
                };

            render_col(
                &mut b,
                MARGIN_X,
                slide.left_heading.as_deref(),
                &slide.left_bullets,
            );
            render_col(
                &mut b,
                MARGIN_X + col_w + gap,
                slide.right_heading.as_deref(),
                &slide.right_bullets,
            );
        }
        SlideLayout::Summary => {
            add_chrome(&mut b, slide, deck_title, slide_num, total_slides, p);
            let mut cursor_y = if slide
                .subtitle
                .as_deref()
                .is_some_and(|s| !s.trim().is_empty())
            {
                1_920_000
            } else {
                1_580_000
            };

            if !slide.metrics.is_empty() {
                let count = slide.metrics.len() as i64;
                let gap = 260_000;
                let card_w = (CONTENT_W - gap * (count - 1)) / count;
                let card_h = if slide.bullets.is_empty() {
                    3_400_000
                } else {
                    2_100_000
                };
                for (i, metric) in slide.metrics.iter().enumerate() {
                    let x = MARGIN_X + (i as i64) * (card_w + gap);
                    render_metric_card(&mut b, x, cursor_y, card_w, card_h, metric, p);
                }
                cursor_y += card_h + 280_000;
            }

            if !slide.bullets.is_empty() {
                let rem_h = (SLIDE_H - cursor_y - 680_000).max(900_000);
                b.rect(
                    MARGIN_X,
                    cursor_y,
                    CONTENT_W,
                    rem_h,
                    p.card_bg,
                    true,
                    Some(p.border),
                );
                let bp = bullet_paragraphs(&slide.bullets, 16, p.ink, p.accent);
                b.text_box(
                    MARGIN_X + 240_000,
                    cursor_y + 120_000,
                    CONTENT_W - 480_000,
                    rem_h - 220_000,
                    &bp,
                    "t",
                );
            }
        }
    }

    format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<p:sld xmlns:a="{A_NS}" xmlns:r="{R_NS}" xmlns:p="{P_NS}">
  <p:cSld>
    <p:bg><p:bgPr><a:solidFill><a:srgbClr val="{bg}"/></a:solidFill><a:effectLst/></p:bgPr></p:bg>
    <p:spTree>
      <p:nvGrpSpPr><p:cNvPr id="1" name=""/><p:cNvGrpSpPr/><p:nvPr/></p:nvGrpSpPr>
      <p:grpSpPr><a:xfrm><a:off x="0" y="0"/><a:ext cx="0" cy="0"/><a:chOff x="0" y="0"/><a:chExt cx="0" cy="0"/></a:xfrm></p:grpSpPr>
      {}
    </p:spTree>
  </p:cSld>
  <p:clrMapOvr><a:masterClrMapping/></p:clrMapOvr>
</p:sld>"#,
        b.xml
    )
}

fn add_chrome(
    b: &mut ShapeBuilder,
    slide: &SlideSpec,
    deck_title: &str,
    slide_num: usize,
    total_slides: usize,
    p: &ThemePalette,
) {
    // Top accent rule
    b.rect(0, 0, SLIDE_W, 91_440, p.accent, false, None);
    // Slide title
    let title_p = paragraph(&slide.title, 28, true, p.ink, "l", 0);
    b.text_box(MARGIN_X, 360_000, CONTENT_W, 740_000, &title_p, "t");
    if let Some(sub) = slide
        .subtitle
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let sub_p = paragraph(sub, 15, false, p.muted, "l", 0);
        b.text_box(MARGIN_X, 1_120_000, CONTENT_W, 480_000, &sub_p, "t");
    }
    // Footer deck title & slide counter
    let foot_l = paragraph(deck_title, 11, false, p.muted, "l", 0);
    b.text_box(
        MARGIN_X,
        SLIDE_H - 520_000,
        CONTENT_W - 1_500_000,
        320_000,
        &foot_l,
        "b",
    );
    let foot_r = paragraph(
        &format!("{slide_num} / {total_slides}"),
        11,
        false,
        p.muted,
        "r",
        0,
    );
    b.text_box(
        SLIDE_W - MARGIN_X - 1_200_000,
        SLIDE_H - 520_000,
        1_200_000,
        320_000,
        &foot_r,
        "b",
    );
}

fn render_metric_card(
    b: &mut ShapeBuilder,
    x: i64,
    y: i64,
    w: i64,
    h: i64,
    metric: &MetricCard,
    p: &ThemePalette,
) {
    b.rect(x, y, w, h, p.card_bg, true, Some(p.border));
    b.rect(x, y, w, 72_000, p.accent, false, None);

    let mut body = paragraph(&metric.label, 14, true, p.muted, "l", 0);
    body.push_str(&paragraph(&metric.value, 32, true, p.accent, "l", 8));
    if let Some(note) = metric
        .note
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        body.push_str(&paragraph(note, 13, false, p.ink, "l", 8));
    }
    b.text_box(
        x + 180_000,
        y + 200_000,
        w - 360_000,
        h - 320_000,
        &body,
        "t",
    );
}
