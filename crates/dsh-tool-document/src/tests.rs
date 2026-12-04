use serde_json::{Value, json};

use crate::*;

fn render_args(input: &str) -> OfficeRenderArgs {
    OfficeRenderArgs {
        input: input.to_owned(),
        pages: None,
        sheet: None,
        range: None,
        dpi: None,
        renderer: None,
    }
}

fn convert_args(input: &str, format: OfficeConversionFormat) -> OfficeConvertArgs {
    OfficeConvertArgs {
        input: input.to_owned(),
        format,
        sheet: None,
    }
}

fn object(value: Value) -> serde_json::Map<String, Value> {
    value.as_object().expect("object").clone()
}

fn invalid(error: dsh_tools::ToolError) -> String {
    assert_eq!(error.code, "INVALID_ARGS");
    error.message
}

#[test]
fn extensions_are_lowercase_and_ignore_dotfiles() {
    assert_eq!(extension_of("a/b/Report.DOCX"), "docx");
    assert_eq!(extension_of("a\\b\\deck.PPTX"), "pptx");
    assert_eq!(extension_of(".pptx"), "");
    assert_eq!(extension_of("name"), "");
    assert_eq!(extension_of("name."), "");
    assert_eq!(extension_of("a.b.c.Ods"), "ods");
}

#[test]
fn input_family_accepts_the_documented_extensions() {
    for (path, family) in [
        ("a.doc", OfficeFamily::Text),
        ("a.docx", OfficeFamily::Text),
        ("a.odt", OfficeFamily::Text),
        ("a.xls", OfficeFamily::Spreadsheet),
        ("a.xlsx", OfficeFamily::Spreadsheet),
        ("a.ods", OfficeFamily::Spreadsheet),
        ("a.ppt", OfficeFamily::Presentation),
        ("a.pptx", OfficeFamily::Presentation),
        ("a.odp", OfficeFamily::Presentation),
        ("a.pdf", OfficeFamily::Pdf),
    ] {
        assert_eq!(input_family(OfficeOperation::Render, path), Ok(family));
    }
    assert_eq!(
        input_family(OfficeOperation::Convert, "a.pdf"),
        Err(args_error(&[
            "cannot convert \"a.pdf\": convert accepts doc, docx, odt, xls, xlsx, ods, ppt, pptx, or odp files".to_owned()
        ]))
    );
    assert_eq!(
        input_family(OfficeOperation::Render, "notes.txt"),
        Err(args_error(&[
            "cannot render \"notes.txt\": render accepts doc, docx, odt, xls, xlsx, ods, ppt, pptx, odp, or pdf files".to_owned()
        ]))
    );
    assert_eq!(
        input_family(OfficeOperation::Render, ".pptx"),
        Err(args_error(&[
            "cannot render \".pptx\": render accepts doc, docx, odt, xls, xlsx, ods, ppt, pptx, odp, or pdf files".to_owned()
        ]))
    );
    assert_eq!(
        input_family(OfficeOperation::Recalculate, "deck.pptx"),
        Err(args_error(&[
            "cannot recalculate \"deck.pptx\": recalculate accepts xls, xlsx, or ods workbooks"
                .to_owned()
        ]))
    );
    assert_eq!(
        input_family(OfficeOperation::Recalculate, "book.xlsx"),
        Ok(OfficeFamily::Spreadsheet)
    );
}

#[test]
fn conversion_outputs_match_each_family() {
    let text: Vec<&str> = conversion_outputs(OfficeFamily::Text)
        .iter()
        .map(|format| format.as_str())
        .collect();
    assert_eq!(text, vec!["pdf", "docx", "odt", "txt"]);
    let spreadsheet: Vec<&str> = conversion_outputs(OfficeFamily::Spreadsheet)
        .iter()
        .map(|format| format.as_str())
        .collect();
    assert_eq!(spreadsheet, vec!["pdf", "xlsx", "ods", "csv"]);
    let presentation: Vec<&str> = conversion_outputs(OfficeFamily::Presentation)
        .iter()
        .map(|format| format.as_str())
        .collect();
    assert_eq!(presentation, vec!["pdf", "pptx", "odp"]);
    assert!(conversion_outputs(OfficeFamily::Pdf).is_empty());
    assert_eq!(OUTPUT_FORMATS.len(), 9);
    assert_eq!(RECALCULATION_FORMATS.len(), 2);
}

#[test]
fn render_selections_are_rejected_with_the_oracle_text() {
    let mut args = render_args("book.xlsx");
    args.pages = Some(vec![1.0]);
    assert_eq!(
        invalid(check_render_arguments(&args, OfficeFamily::Spreadsheet).unwrap_err()),
        "invalid arguments: pages does not apply to spreadsheets; select sheet and range instead"
    );

    for pages in [vec![], vec![0.0], vec![1.0, 1.0], vec![1.5]] {
        let mut args = render_args("deck.pptx");
        args.pages = Some(pages);
        assert_eq!(
            invalid(check_render_arguments(&args, OfficeFamily::Presentation).unwrap_err()),
            "invalid arguments: pages must list distinct one-based page numbers"
        );
    }

    let mut args = render_args("deck.pptx");
    args.sheet = Some("A".to_owned());
    assert_eq!(
        invalid(check_render_arguments(&args, OfficeFamily::Presentation).unwrap_err()),
        "invalid arguments: sheet applies only to spreadsheets"
    );

    let mut args = render_args("book.xlsx");
    args.range = Some("A1".to_owned());
    assert_eq!(
        invalid(check_render_arguments(&args, OfficeFamily::Spreadsheet).unwrap_err()),
        "invalid arguments: range requires sheet"
    );

    let mut args = render_args("book.xlsx");
    args.sheet = Some(" ".to_owned());
    assert_eq!(
        invalid(check_render_arguments(&args, OfficeFamily::Spreadsheet).unwrap_err()),
        "invalid arguments: sheet must be an exact worksheet name"
    );

    for dpi in [23.0, 601.0, 96.5] {
        let mut args = render_args("deck.pptx");
        args.dpi = Some(dpi);
        assert_eq!(
            invalid(check_render_arguments(&args, OfficeFamily::Presentation).unwrap_err()),
            "invalid arguments: dpi must be an integer from 24 to 600"
        );
    }

    let mut args = render_args("deck.pptx");
    args.renderer = Some(DocumentRenderer::Poppler);
    assert_eq!(
        invalid(check_render_arguments(&args, OfficeFamily::Presentation).unwrap_err()),
        "invalid arguments: renderer poppler renders only pdf; omit renderer or choose libreoffice"
    );

    let mut args = render_args("book.xlsx");
    args.sheet = Some("Data".to_owned());
    args.range = Some("A1:B2".to_owned());
    args.dpi = Some(600.0);
    assert!(check_render_arguments(&args, OfficeFamily::Spreadsheet).is_ok());

    let mut args = render_args("scan.pdf");
    args.renderer = Some(DocumentRenderer::Poppler);
    args.pages = Some(vec![1.0, 2.0]);
    assert!(check_render_arguments(&args, OfficeFamily::Pdf).is_ok());
}

#[test]
fn conversion_selections_are_rejected_with_the_oracle_text() {
    assert_eq!(
        invalid(
            check_conversion_arguments(
                &convert_args("report.docx", OfficeConversionFormat::Xlsx),
                OfficeFamily::Text
            )
            .unwrap_err()
        ),
        "invalid arguments: cannot convert \"report.docx\" to xlsx: this file converts to pdf, docx, odt, txt"
    );

    let mut args = convert_args("book.xlsx", OfficeConversionFormat::Pdf);
    args.sheet = Some("A".to_owned());
    assert_eq!(
        invalid(check_conversion_arguments(&args, OfficeFamily::Spreadsheet).unwrap_err()),
        "invalid arguments: sheet applies only to CSV conversion"
    );

    let mut args = convert_args("book.xlsx", OfficeConversionFormat::Csv);
    args.sheet = Some(" ".to_owned());
    assert_eq!(
        invalid(check_conversion_arguments(&args, OfficeFamily::Spreadsheet).unwrap_err()),
        "invalid arguments: sheet must be an exact worksheet name"
    );

    let mut args = convert_args("deck.pptx", OfficeConversionFormat::Xlsx);
    args.sheet = None;
    assert_eq!(
        invalid(check_conversion_arguments(&args, OfficeFamily::Presentation).unwrap_err()),
        "invalid arguments: cannot convert \"deck.pptx\" to xlsx: this file converts to pdf, pptx, odp"
    );

    let args = convert_args("book.xlsx", OfficeConversionFormat::Csv);
    let mut with_sheet = args.clone();
    with_sheet.sheet = Some("Data".to_owned());
    assert!(check_conversion_arguments(&with_sheet, OfficeFamily::Spreadsheet).is_ok());
}

#[test]
fn undeclared_parameters_name_the_office_tools_that_accept_them() {
    let args = object(json!({"input": "deck.pptx", "output": "deck.pdf"}));
    assert_eq!(
        invalid(check_parameter_names(OfficeToolName::DocumentRender, &args).unwrap_err()),
        "invalid arguments: document_render does not accept output"
    );

    let args = object(json!({"input": "deck.pptx", "format": "pdf"}));
    assert_eq!(
        invalid(check_parameter_names(OfficeToolName::DocumentRender, &args).unwrap_err()),
        "invalid arguments: format applies only to document_convert or document_recalculate"
    );

    let args = object(json!({"input": "book.xlsx", "format": "xlsx", "sheet": "Data"}));
    assert_eq!(
        invalid(check_parameter_names(OfficeToolName::DocumentRecalculate, &args).unwrap_err()),
        "invalid arguments: sheet applies only to document_render or document_convert"
    );

    let args = object(json!({"input": "deck.pptx", "pages": [1]}));
    assert_eq!(
        invalid(check_parameter_names(OfficeToolName::DocumentConvert, &args).unwrap_err()),
        "invalid arguments: pages applies only to document_render"
    );

    let args = object(json!({
        "input": "deck.pptx", "pages": [1], "dpi": 96, "renderer": "libreoffice"
    }));
    assert!(check_parameter_names(OfficeToolName::DocumentRender, &args).is_ok());
}

#[test]
fn render_content_lists_pages_with_images() {
    let value = OfficeRenderValue {
        path: "/a.pdf".to_owned(),
        page_count: 3,
        dpi: 96,
        missing_fonts: Vec::new(),
        renderer: DocumentRenderer::Libreoffice,
        images: vec![OfficeRenderedImage {
            media_type: "image/png".to_owned(),
            bytes: 10,
            width: 1,
            height: 1,
            original_dimensions: None,
            page: Some(2),
            sheet: None,
            range: None,
            attachment_id: "img-1".to_owned(),
            path: None,
        }],
    };
    let blocks = render_images_content(&value);
    assert_eq!(blocks.len(), 3);
    assert_eq!(
        blocks[0],
        json!({
            "type": "text",
            "text": "Rendered 1 image of /a.pdf (3 in the document) at 96 DPI with libreoffice."
        })
    );
    assert_eq!(blocks[1], json!({"type": "text", "text": "Page 2: 1x1 px"}));
    assert_eq!(
        blocks[2],
        json!({
            "type": "image",
            "attachment": {
                "attachmentId": "img-1",
                "mediaType": "image/png",
                "bytes": 10,
                "width": 1,
                "height": 1
            }
        })
    );
}

#[test]
fn render_content_names_sheets_and_substituted_fonts() {
    let value = OfficeRenderValue {
        path: "/b.xlsx".to_owned(),
        page_count: 2,
        dpi: 144,
        missing_fonts: vec!["Aptos".to_owned()],
        renderer: DocumentRenderer::Libreoffice,
        images: vec![
            OfficeRenderedImage {
                media_type: "image/png".to_owned(),
                bytes: 1,
                width: 1,
                height: 1,
                original_dimensions: Some(OriginalDimensions {
                    width: 2,
                    height: 2,
                }),
                page: None,
                sheet: Some("Data".to_owned()),
                range: Some("A1:B2".to_owned()),
                attachment_id: "a".to_owned(),
                path: None,
            },
            OfficeRenderedImage {
                media_type: "image/png".to_owned(),
                bytes: 1,
                width: 1,
                height: 1,
                original_dimensions: None,
                page: None,
                sheet: Some("Data".to_owned()),
                range: None,
                attachment_id: "b".to_owned(),
                path: None,
            },
        ],
    };
    let blocks = render_images_content(&value);
    assert_eq!(
        blocks[0]["text"],
        "Rendered 2 images of /b.xlsx (2 in the document) at 144 DPI with libreoffice.\nFonts not installed and substituted: Aptos."
    );
    assert_eq!(
        blocks[1],
        json!({"type": "text", "text": "Sheet \"Data\" A1:B2: 1x1 px"})
    );
    assert_eq!(
        blocks[2]["attachment"]["originalDimensions"],
        json!({"width": 2, "height": 2})
    );
    assert_eq!(
        blocks[3],
        json!({"type": "text", "text": "Sheet \"Data\": 1x1 px"})
    );
}

#[test]
fn file_content_reports_the_temporary_file_and_copy_instruction() {
    let converted = OfficeFileValue {
        operation: OfficeFileOperation::Convert,
        path: "/w/book.xlsx".to_owned(),
        file: "/h/out/book.xlsx".to_owned(),
        format: "pdf".to_owned(),
        bytes: 9,
        page_count: Some(1),
        missing_fonts: Vec::new(),
    };
    assert_eq!(
        render_file_content(&converted),
        vec![json!({
            "type": "text",
            "text": "Converted /w/book.xlsx to pdf (9 bytes, 1 page): /h/out/book.xlsx\nCopy this temporary file to its destination with the shell now; it may be deleted after a retention period or to free space, and is deleted when this conversation ends."
        })]
    );

    let recalculated = OfficeFileValue {
        operation: OfficeFileOperation::Recalculate,
        path: "/w/book.xlsx".to_owned(),
        file: "/h/out/book.ods".to_owned(),
        format: "ods".to_owned(),
        bytes: 9,
        page_count: None,
        missing_fonts: vec!["Aptos".to_owned()],
    };
    assert_eq!(
        render_file_content(&recalculated),
        vec![json!({
            "type": "text",
            "text": "Recalculated /w/book.xlsx to ods (9 bytes): /h/out/book.ods\nCopy this temporary file to its destination with the shell now; it may be deleted after a retention period or to free space, and is deleted when this conversation ends.\nFonts not installed and substituted: Aptos."
        })]
    );

    let mut plural = converted;
    plural.page_count = Some(2);
    assert!(
        render_file_content(&plural)[0]["text"]
            .as_str()
            .expect("text")
            .contains("(9 bytes, 2 pages)")
    );
}

#[test]
fn office_kit_codes_map_to_tool_codes() {
    let table = [
        ("unavailable", OfficeToolErrorCode::Unavailable),
        ("busy", OfficeToolErrorCode::Busy),
        ("input-too-large", OfficeToolErrorCode::InputTooLarge),
        ("output-too-large", OfficeToolErrorCode::OutputTooLarge),
        ("invalid-document", OfficeToolErrorCode::InvalidDocument),
        ("unsupported-format", OfficeToolErrorCode::UnsupportedFormat),
        ("invalid-request", OfficeToolErrorCode::InvalidRequest),
        ("invalid-output", OfficeToolErrorCode::InvalidOutput),
        ("timeout", OfficeToolErrorCode::Timeout),
        ("source-changed", OfficeToolErrorCode::SourceChanged),
        ("failed", OfficeToolErrorCode::ConversionFailed),
    ];
    for (kit, expected) in table {
        assert_eq!(tool_error_code_for_kit_code(kit), Some(expected));
    }
    assert_eq!(tool_error_code_for_kit_code("unknown"), None);
    assert_eq!(OFFICE_TOOL_ERROR_CODES.len(), 13);
    assert_eq!(
        OfficeToolErrorCode::ModelDoesNotSupportImages.as_str(),
        "MODEL_DOES_NOT_SUPPORT_IMAGES"
    );
    let error = OfficeToolError::new(OfficeToolErrorCode::Busy, "the converter is busy");
    assert_eq!(error.to_string(), "OFFICE_BUSY: the converter is busy");
}
