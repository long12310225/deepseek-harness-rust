//! The browser-use tool surface.
//!
//! Port of the pinned Playwright MCP server's default catalog (the tools the
//! oracle exposes as `mcp__playwright-mcp__<tool>`). Names, descriptions, and
//! parameter schemas are transcribed from the pinned server's `tools/list`
//! answer; result frames come from [`crate::render`].
//!
//! Model-facing names keep the oracle's MCP namespace so a recorded Session's
//! tool catalog matches the oracle's. The MCP transport itself is not ported:
//! every tool dispatches to [`BrowserHost`] over newline JSON-RPC.

use crate::config::{BrowserConfig, ImageResponses};
use crate::host::{BrowserHost, ConsoleEntry, HostError, HostResult, SnapshotMode};
use crate::render::{
    PageState, ScreenshotKind, Sections, SnapshotSection, TabState, console_event,
    image_diagnostic, printable_link, screenshot_code, screenshot_result_lines,
    timestamped_file_name,
};
use crate::snapshot::{Matcher, find, limit_depth, render_yaml};
use dsh_tools::{Tool, ToolContext, ToolError, ToolOutput};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

/// The provider identity the oracle registers and shows in diagnostics.
pub const BROWSER_PROVIDER_NAME: &str = "playwright-mcp";

/// The model-facing namespace every tool name carries.
#[must_use]
pub fn tool_namespace() -> String {
    format!("mcp__{BROWSER_PROVIDER_NAME}__")
}

/// Every tool's raw (`browser_*`) name, in the pinned server's listing order.
#[must_use]
pub fn browser_tool_names() -> Vec<String> {
    SPECS.iter().map(|spec| spec.raw.to_owned()).collect()
}

struct ToolSpec {
    raw: &'static str,
    name: &'static str,
}

/// The pinned server's default catalog, in its own order, with the model-facing
/// names the oracle records (`mcp__playwright-mcp__<tool>`).
const SPECS: &[ToolSpec] = &[
    ToolSpec {
        raw: "browser_close",
        name: "mcp__playwright-mcp__browser_close",
    },
    ToolSpec {
        raw: "browser_resize",
        name: "mcp__playwright-mcp__browser_resize",
    },
    ToolSpec {
        raw: "browser_console_messages",
        name: "mcp__playwright-mcp__browser_console_messages",
    },
    ToolSpec {
        raw: "browser_handle_dialog",
        name: "mcp__playwright-mcp__browser_handle_dialog",
    },
    ToolSpec {
        raw: "browser_evaluate",
        name: "mcp__playwright-mcp__browser_evaluate",
    },
    ToolSpec {
        raw: "browser_file_upload",
        name: "mcp__playwright-mcp__browser_file_upload",
    },
    ToolSpec {
        raw: "browser_drop",
        name: "mcp__playwright-mcp__browser_drop",
    },
    ToolSpec {
        raw: "browser_find",
        name: "mcp__playwright-mcp__browser_find",
    },
    ToolSpec {
        raw: "browser_fill_form",
        name: "mcp__playwright-mcp__browser_fill_form",
    },
    ToolSpec {
        raw: "browser_press_key",
        name: "mcp__playwright-mcp__browser_press_key",
    },
    ToolSpec {
        raw: "browser_type",
        name: "mcp__playwright-mcp__browser_type",
    },
    ToolSpec {
        raw: "browser_navigate",
        name: "mcp__playwright-mcp__browser_navigate",
    },
    ToolSpec {
        raw: "browser_navigate_back",
        name: "mcp__playwright-mcp__browser_navigate_back",
    },
    ToolSpec {
        raw: "browser_network_requests",
        name: "mcp__playwright-mcp__browser_network_requests",
    },
    ToolSpec {
        raw: "browser_network_request",
        name: "mcp__playwright-mcp__browser_network_request",
    },
    ToolSpec {
        raw: "browser_run_code_unsafe",
        name: "mcp__playwright-mcp__browser_run_code_unsafe",
    },
    ToolSpec {
        raw: "browser_take_screenshot",
        name: "mcp__playwright-mcp__browser_take_screenshot",
    },
    ToolSpec {
        raw: "browser_snapshot",
        name: "mcp__playwright-mcp__browser_snapshot",
    },
    ToolSpec {
        raw: "browser_click",
        name: "mcp__playwright-mcp__browser_click",
    },
    ToolSpec {
        raw: "browser_drag",
        name: "mcp__playwright-mcp__browser_drag",
    },
    ToolSpec {
        raw: "browser_hover",
        name: "mcp__playwright-mcp__browser_hover",
    },
    ToolSpec {
        raw: "browser_select_option",
        name: "mcp__playwright-mcp__browser_select_option",
    },
    ToolSpec {
        raw: "browser_tabs",
        name: "mcp__playwright-mcp__browser_tabs",
    },
    ToolSpec {
        raw: "browser_wait_for",
        name: "mcp__playwright-mcp__browser_wait_for",
    },
];

/// The `--caps=vision` catalog, in the pinned server's order.
const VISION_SPECS: &[ToolSpec] = &[
    ToolSpec {
        raw: "browser_mouse_move_xy",
        name: "mcp__playwright-mcp__browser_mouse_move_xy",
    },
    ToolSpec {
        raw: "browser_mouse_click_xy",
        name: "mcp__playwright-mcp__browser_mouse_click_xy",
    },
    ToolSpec {
        raw: "browser_mouse_drag_xy",
        name: "mcp__playwright-mcp__browser_mouse_drag_xy",
    },
    ToolSpec {
        raw: "browser_mouse_down",
        name: "mcp__playwright-mcp__browser_mouse_down",
    },
    ToolSpec {
        raw: "browser_mouse_up",
        name: "mcp__playwright-mcp__browser_mouse_up",
    },
    ToolSpec {
        raw: "browser_mouse_wheel",
        name: "mcp__playwright-mcp__browser_mouse_wheel",
    },
];

/// The `--caps=vision` tool names, in the pinned server's order.
#[must_use]
pub fn vision_tool_names() -> Vec<String> {
    VISION_SPECS
        .iter()
        .map(|spec| spec.raw.to_owned())
        .collect()
}

/// One tool's model-facing description, verbatim from the pinned server.
#[must_use]
pub fn description_for(name: &str) -> &'static str {
    match name {
        "browser_close" => "Close the page",
        "browser_resize" => "Resize the browser window",
        "browser_console_messages" => "Returns all console messages",
        "browser_handle_dialog" => "Handle a dialog",
        "browser_evaluate" => "Evaluate JavaScript expression on page or element",
        "browser_file_upload" => "Upload one or multiple files",
        "browser_drop" => {
            "Drop files or MIME-typed data onto an element, as if dragged from outside the page. At least one of \"paths\" or \"data\" must be provided."
        }
        "browser_find" => {
            "Search the accessibility snapshot of the current page for text or a regular expression. Returns matching snapshot nodes with a few lines of surrounding context (like search snippets), each shown under its path from the root of the tree, which is cheaper than capturing the whole snapshot when you only need to locate an element and its ref."
        }
        "browser_fill_form" => "Fill multiple form fields",
        "browser_press_key" => "Press a key on the keyboard",
        "browser_type" => "Type text into editable element",
        "browser_navigate" => "Navigate to a URL",
        "browser_navigate_back" => "Go back to the previous page in the history",
        "browser_network_requests" => {
            "Returns a numbered list of network requests since loading the page. Use browser_network_request with the number to get full details."
        }
        "browser_network_request" => {
            "Returns full details (headers and body) of a single network request, or a single part if `part` is set. Use the number from browser_network_requests."
        }
        "browser_run_code_unsafe" => {
            "Run a Playwright code snippet. Unsafe: executes arbitrary JavaScript in the Playwright server process and is RCE-equivalent."
        }
        "browser_take_screenshot" => {
            "Take a screenshot of the current page. You can't perform actions based on the screenshot, use browser_snapshot for actions."
        }
        "browser_snapshot" => {
            "Capture accessibility snapshot of the current page, this is better than screenshot"
        }
        "browser_click" => "Perform click on a web page",
        "browser_drag" => "Perform drag and drop between two elements",
        "browser_hover" => "Hover over element on page",
        "browser_select_option" => "Select an option in a dropdown",
        "browser_tabs" => "List, create, close, or select a browser tab.",
        "browser_wait_for" => "Wait for text to appear or disappear or a specified time to pass",
        "browser_mouse_move_xy" => "Move mouse to a given position",
        "browser_mouse_click_xy" => "Click mouse button at a given position",
        "browser_mouse_drag_xy" => "Drag left mouse button to a given position",
        "browser_mouse_down" => "Press mouse down",
        "browser_mouse_up" => "Press mouse up",
        "browser_mouse_wheel" => "Scroll mouse wheel",
        _ => "",
    }
}

const ELEMENT_DESCRIPTION: &str =
    "Human-readable element description used to obtain permission to interact with the element";
const TARGET_DESCRIPTION: &str =
    "Exact target element reference from the page snapshot, or a unique element selector";

fn element_property() -> Value {
    json!({"type": "string", "description": ELEMENT_DESCRIPTION})
}

fn target_property() -> Value {
    json!({"type": "string", "description": TARGET_DESCRIPTION})
}

/// One tool's parameter schema, verbatim from the pinned server (with the
/// enforced-schema subset applied: no `$schema` marker, no numeric bounds).
#[must_use]
pub fn parameters_for(name: &str) -> Value {
    let object = |properties: Value, required: Value| {
        let mut schema = json!({"type": "object", "properties": properties});
        if let Some(required) = required.as_array() {
            schema["required"] = Value::Array(required.clone());
        }
        schema["additionalProperties"] = json!(false);
        schema
    };
    match name {
        "browser_close" | "browser_navigate_back" => {
            json!({"type": "object", "properties": {}, "additionalProperties": false})
        }
        "browser_resize" => object(
            json!({
                "width": {"type": "number", "description": "Width of the browser window"},
                "height": {"type": "number", "description": "Height of the browser window"}
            }),
            json!(["width", "height"]),
        ),
        "browser_console_messages" => object(
            json!({
                "level": {
                    "type": "string",
                    "enum": ["error", "warning", "info", "debug"],
                    "default": "info",
                    "description": "Level of the console messages to return. Each level includes the messages of more severe levels. Defaults to \"info\"."
                },
                "all": {
                    "type": "boolean",
                    "description": "Return all console messages since the beginning of the session, not just since the last navigation. Defaults to false."
                },
                "filename": {
                    "type": "string",
                    "description": "Filename to save the console messages to. If not provided, messages are returned as text."
                }
            }),
            json!(["level"]),
        ),
        "browser_handle_dialog" => object(
            json!({
                "accept": {"type": "boolean", "description": "Whether to accept the dialog."},
                "promptText": {"type": "string", "description": "The text of the prompt in case of a prompt dialog."}
            }),
            json!(["accept"]),
        ),
        "browser_evaluate" => object(
            json!({
                "element": element_property(),
                "target": target_property(),
                "function": {
                    "type": "string",
                    "description": "() => { /* code */ } or (element) => { /* code */ } when element is provided"
                },
                "filename": {
                    "type": "string",
                    "description": "Filename to save the result to. If not provided, result is returned as text."
                }
            }),
            json!(["function"]),
        ),
        "browser_file_upload" => object(
            json!({
                "paths": {
                    "type": "array",
                    "items": {"type": "string"},
                    "description": "The absolute paths to the files to upload. Can be single file or multiple files. If omitted, file chooser is cancelled."
                }
            }),
            json!([]),
        ),
        "browser_drop" => object(
            json!({
                "element": element_property(),
                "target": target_property(),
                "paths": {
                    "type": "array",
                    "items": {"type": "string"},
                    "description": "Absolute paths to files to drop onto the element."
                },
                "data": {
                    "type": "object",
                    "description": "Data to drop, as a map of MIME type to string value (e.g. {\"text/plain\": \"hello\", \"text/uri-list\": \"https://example.com\"}).",
                    "properties": {},
                    "additionalProperties": true
                }
            }),
            json!(["target"]),
        ),
        "browser_find" => object(
            json!({
                "text": {
                    "type": "string",
                    "description": "Plain text to search for in the page snapshot (case-insensitive substring match). Provide either text or regex, not both."
                },
                "regex": {
                    "type": "string",
                    "description": "Regular expression to search for in the page snapshot. Matching is case-sensitive by default; wrap the pattern in slashes to add flags, e.g. \"/error/i\" for case-insensitive. Provide either text or regex, not both."
                }
            }),
            json!([]),
        ),
        "browser_fill_form" => object(
            json!({
                "fields": {
                    "type": "array",
                    "description": "Fields to fill in",
                    "items": {
                        "type": "object",
                        "properties": {
                            "element": element_property(),
                            "target": target_property(),
                            "name": {"type": "string", "description": "Human-readable field name"},
                            "type": {
                                "type": "string",
                                "enum": ["textbox", "checkbox", "radio", "combobox", "slider"],
                                "description": "Type of the field"
                            },
                            "value": {
                                "type": "string",
                                "description": "Value to fill in the field. If the field is a checkbox, the value should be `true` or `false`. If the field is a combobox, the value should be the text of the option."
                            }
                        },
                        "required": ["target", "name", "type", "value"],
                        "additionalProperties": false
                    }
                }
            }),
            json!(["fields"]),
        ),
        "browser_press_key" => object(
            json!({
                "key": {
                    "type": "string",
                    "description": "Name of the key to press or a character to generate, such as `ArrowLeft` or `a`"
                }
            }),
            json!(["key"]),
        ),
        "browser_type" => object(
            json!({
                "element": element_property(),
                "target": target_property(),
                "text": {"type": "string", "description": "Text to type into the element"},
                "submit": {
                    "type": "boolean",
                    "description": "Whether to submit entered text (press Enter after)"
                },
                "slowly": {
                    "type": "boolean",
                    "description": "Whether to type one character at a time. Useful for triggering key handlers in the page. By default entire text is filled in at once."
                }
            }),
            json!(["target", "text"]),
        ),
        "browser_navigate" => object(
            json!({"url": {"type": "string", "description": "The URL to navigate to"}}),
            json!(["url"]),
        ),
        "browser_network_requests" => object(
            json!({
                "static": {
                    "type": "boolean",
                    "default": false,
                    "description": "Whether to include successful static resources like images, fonts, scripts, etc. Defaults to false."
                },
                "filter": {
                    "type": "string",
                    "description": "Only return requests whose URL matches this regexp (e.g. \"/api/.*user\")."
                },
                "filename": {
                    "type": "string",
                    "description": "Filename to save the network requests to. If not provided, requests are returned as text."
                }
            }),
            json!(["static"]),
        ),
        "browser_network_request" => object(
            json!({
                "index": {
                    "type": "integer",
                    "description": "1-based index of the request, as printed by browser_network_requests."
                },
                "part": {
                    "type": "string",
                    "enum": ["request-headers", "request-body", "response-headers", "response-body"],
                    "description": "Return only this part of the request. Omit to return full details."
                },
                "filename": {
                    "type": "string",
                    "description": "Filename to save the result to. If not provided, output is returned as text."
                }
            }),
            json!(["index"]),
        ),
        "browser_run_code_unsafe" => object(
            json!({
                "code": {
                    "type": "string",
                    "description": "A JavaScript function containing Playwright code to execute. It will be invoked with a single argument, page, which you can use for any page interaction. For example: `async (page) => { await page.getByRole('button', { name: 'Submit' }).click(); return await page.title(); }`"
                },
                "filename": {
                    "type": "string",
                    "description": "Load code from the specified file. If both code and filename are provided, code will be ignored."
                }
            }),
            json!([]),
        ),
        "browser_take_screenshot" => object(
            json!({
                "element": element_property(),
                "target": target_property(),
                "type": {
                    "type": "string",
                    "enum": ["png", "jpeg", "webp"],
                    "description": "Image format for the screenshot. If unset, inferred from the filename extension, otherwise png."
                },
                "filename": {
                    "type": "string",
                    "description": "File name to save the screenshot to. Defaults to `page-{timestamp}.{png|jpeg|webp}` if not specified. Prefer relative file names to stay within the output directory."
                },
                "fullPage": {
                    "type": "boolean",
                    "description": "When true, takes a screenshot of the full scrollable page, instead of the currently visible viewport. Cannot be used with element screenshots."
                },
                "scale": {
                    "type": "string",
                    "enum": ["css", "device"],
                    "default": "css",
                    "description": "Image resolution scale. \"css\" produces a screenshot sized in CSS pixels (smaller, consistent across devices). \"device\" produces a high-resolution screenshot using device pixels (larger, accounts for the device pixel ratio). Default is css."
                }
            }),
            json!(["scale"]),
        ),
        "browser_snapshot" => object(
            json!({
                "target": target_property(),
                "filename": {
                    "type": "string",
                    "description": "Save snapshot to markdown file instead of returning it in the response."
                },
                "depth": {"type": "number", "description": "Limit the depth of the snapshot tree"},
                "boxes": {
                    "type": "boolean",
                    "description": "Include each element's bounding box as [box=x,y,width,height] in the snapshot. Coordinates are viewport-relative, in CSS pixels (Element.getBoundingClientRect)"
                }
            }),
            json!([]),
        ),
        "browser_click" => object(
            json!({
                "element": element_property(),
                "target": target_property(),
                "doubleClick": {
                    "type": "boolean",
                    "description": "Whether to perform a double click instead of a single click"
                },
                "button": {
                    "type": "string",
                    "enum": ["left", "right", "middle"],
                    "description": "Button to click, defaults to left"
                },
                "modifiers": {
                    "type": "array",
                    "items": {"type": "string", "enum": ["Alt", "Control", "ControlOrMeta", "Meta", "Shift"]},
                    "description": "Modifier keys to press"
                }
            }),
            json!(["target"]),
        ),
        "browser_drag" => object(
            json!({
                "startElement": {
                    "type": "string",
                    "description": "Human-readable source element description used to obtain the permission to interact with the element"
                },
                "startTarget": target_property(),
                "endElement": {"type": "string", "description": "Human-readable target element description used to obtain the permission to interact with the element"},
                "endTarget": target_property()
            }),
            json!(["startTarget", "endTarget"]),
        ),
        "browser_hover" => object(
            json!({
                "element": element_property(),
                "target": target_property()
            }),
            json!(["target"]),
        ),
        "browser_select_option" => object(
            json!({
                "element": element_property(),
                "target": target_property(),
                "values": {
                    "type": "array",
                    "items": {"type": "string"},
                    "description": "Array of values to select in the dropdown. This can be a single value or multiple values."
                }
            }),
            json!(["target", "values"]),
        ),
        "browser_tabs" => object(
            json!({
                "action": {
                    "type": "string",
                    "enum": ["list", "new", "close", "select"],
                    "description": "Operation to perform"
                },
                "index": {
                    "type": "number",
                    "description": "Tab index, used for close/select. If omitted for close, current tab is closed."
                },
                "url": {
                    "type": "string",
                    "description": "URL to navigate to in the new tab, used for new."
                }
            }),
            json!(["action"]),
        ),
        "browser_wait_for" => object(
            json!({
                "time": {"type": "number", "description": "The time to wait in seconds"},
                "text": {"type": "string", "description": "The text to wait for"},
                "textGone": {"type": "string", "description": "The text to wait for to disappear"}
            }),
            json!([]),
        ),
        "browser_mouse_move_xy" => object(
            json!({
                "x": {"type": "number", "description": "X coordinate"},
                "y": {"type": "number", "description": "Y coordinate"}
            }),
            json!(["x", "y"]),
        ),
        "browser_mouse_click_xy" => object(
            json!({
                "x": {"type": "number", "description": "X coordinate"},
                "y": {"type": "number", "description": "Y coordinate"},
                "button": {
                    "type": "string",
                    "enum": ["left", "right", "middle"],
                    "description": "Button to click, defaults to left"
                },
                "clickCount": {"type": "number", "description": "Number of clicks, defaults to 1"},
                "delay": {
                    "type": "number",
                    "description": "Time to wait between mouse down and mouse up in milliseconds, defaults to 0"
                }
            }),
            json!(["x", "y"]),
        ),
        "browser_mouse_drag_xy" => object(
            json!({
                "startX": {"type": "number", "description": "Start X coordinate"},
                "startY": {"type": "number", "description": "Start Y coordinate"},
                "endX": {"type": "number", "description": "End X coordinate"},
                "endY": {"type": "number", "description": "End Y coordinate"}
            }),
            json!(["startX", "startY", "endX", "endY"]),
        ),
        "browser_mouse_down" | "browser_mouse_up" => object(
            json!({
                "button": {
                    "type": "string",
                    "enum": ["left", "right", "middle"],
                    "description": "Button to press, defaults to left"
                }
            }),
            json!([]),
        ),
        "browser_mouse_wheel" => object(
            json!({
                "deltaX": {"type": "number", "default": 0, "description": "X delta"},
                "deltaY": {"type": "number", "default": 0, "description": "Y delta"}
            }),
            json!(["deltaX", "deltaY"]),
        ),
        _ => json!({"type": "object", "properties": {}, "additionalProperties": false}),
    }
}

/// A live tool surface over one Session's browser host.
#[derive(Debug)]
pub struct BrowserTools {
    host: Arc<BrowserHost>,
    config: Arc<BrowserConfig>,
}

impl BrowserTools {
    /// Build the surface over a running host.
    #[must_use]
    pub fn new(host: Arc<BrowserHost>, config: Arc<BrowserConfig>) -> Self {
        Self { host, config }
    }

    /// The provider configuration in force.
    #[must_use]
    pub fn config(&self) -> &BrowserConfig {
        &self.config
    }

    /// The host serving these tools.
    #[must_use]
    pub fn host(&self) -> &Arc<BrowserHost> {
        &self.host
    }

    /// Whether the `--caps=vision` group is enabled.
    #[must_use]
    pub fn vision_enabled(&self) -> bool {
        self.config
            .caps
            .contains(&crate::config::BrowserCapability::Vision)
    }

    /// Every tool, named with the oracle's MCP namespace.
    #[must_use]
    pub fn tools(self: &Arc<Self>) -> Vec<Arc<dyn Tool>> {
        let mut specs: Vec<&'static ToolSpec> = SPECS.iter().collect();
        if self.vision_enabled() {
            specs.extend(VISION_SPECS.iter());
        }
        specs
            .into_iter()
            .map(|spec| {
                Arc::new(BrowserTool {
                    owner: Arc::clone(self),
                    spec,
                }) as Arc<dyn Tool>
            })
            .collect()
    }

    /// One tool by its raw name; capability-gated tools exist only when their
    /// group is enabled.
    #[must_use]
    pub fn tool(self: &Arc<Self>, raw_name: &str) -> Option<Arc<dyn Tool>> {
        let mut specs: Vec<&'static ToolSpec> = SPECS.iter().collect();
        if self.vision_enabled() {
            specs.extend(VISION_SPECS.iter());
        }
        specs
            .into_iter()
            .find(|spec| spec.raw == raw_name)
            .map(|spec| {
                Arc::new(BrowserTool {
                    owner: Arc::clone(self),
                    spec,
                }) as Arc<dyn Tool>
            })
    }

    /// Execute one call: validate, dispatch to the host, then frame the result.
    async fn execute(
        &self,
        raw_name: &str,
        arguments: &Value,
        context: &ToolContext,
    ) -> Result<ToolOutput, ToolError> {
        let arguments = self.prepare(raw_name, arguments)?;
        let result = self
            .host
            .call(raw_name, &arguments, &context.working_dir)
            .await
            .map_err(host_error)?;
        self.finish(raw_name, &arguments, result, context).await
    }

    /// Tool-specific argument checks the schema subset cannot express.
    fn prepare(&self, raw_name: &str, arguments: &Value) -> Result<Value, ToolError> {
        let arguments = arguments.clone();
        let require = |field: &str| require_field(&arguments, field, raw_name);
        match raw_name {
            "browser_navigate" => {
                let url = require("url")?;
                if url.trim().is_empty() {
                    return Err(invalid_arguments(
                        raw_name,
                        "url must be a non-empty string",
                    ));
                }
            }
            "browser_click" | "browser_hover" => {
                require("target")?;
            }
            "browser_type" => {
                require("target")?;
                require("text")?;
            }
            "browser_press_key" => {
                require("key")?;
            }
            "browser_select_option" => {
                require("target")?;
                if !arguments
                    .get("values")
                    .and_then(Value::as_array)
                    .is_some_and(|values| !values.is_empty())
                {
                    return Err(invalid_arguments(
                        raw_name,
                        "values must be a non-empty array of strings",
                    ));
                }
            }
            "browser_drag" => {
                require("startTarget")?;
                require("endTarget")?;
            }
            "browser_fill_form" => {
                if !arguments
                    .get("fields")
                    .and_then(Value::as_array)
                    .is_some_and(|fields| !fields.is_empty())
                {
                    return Err(invalid_arguments(
                        raw_name,
                        "fields must be a non-empty array",
                    ));
                }
            }
            "browser_find" => {
                let text = arguments.get("text").and_then(Value::as_str);
                let regex = arguments.get("regex").and_then(Value::as_str);
                Matcher::build(text, regex)
                    .map_err(|reason| invalid_arguments(raw_name, &reason))?;
            }
            "browser_run_code_unsafe" => {
                if arguments.get("code").and_then(Value::as_str).is_none()
                    && arguments.get("filename").and_then(Value::as_str).is_none()
                {
                    return Err(invalid_arguments(
                        raw_name,
                        "code or filename must be provided",
                    ));
                }
            }
            "browser_wait_for" => {
                let has_any = ["time", "text", "textGone"]
                    .iter()
                    .any(|field| !arguments.get(*field).is_none_or(Value::is_null));
                if !has_any {
                    return Err(invalid_arguments(
                        raw_name,
                        "one of time, text, or textGone is required",
                    ));
                }
            }
            "browser_take_screenshot" => {
                if arguments.get("target").is_some()
                    && arguments.get("fullPage").and_then(Value::as_bool) == Some(true)
                {
                    return Err(invalid_arguments(
                        raw_name,
                        "fullPage cannot be used with element screenshots",
                    ));
                }
            }
            "browser_network_request"
                if arguments.get("index").and_then(Value::as_u64).is_none() =>
            {
                return Err(invalid_arguments(
                    raw_name,
                    "index must be a positive integer",
                ));
            }
            _ => {}
        }
        Ok(arguments)
    }

    /// Frame one helper result as the model-facing output.
    async fn finish(
        &self,
        raw_name: &str,
        arguments: &Value,
        result: HostResult,
        context: &ToolContext,
    ) -> Result<ToolOutput, ToolError> {
        if let Some(error) = &result.error {
            return Err(ToolError::new("BROWSER_ACTION_FAILED", error.clone()));
        }
        let output_dir = self.output_dir(&context.working_dir);
        let now = now_millis();
        let mut sections = Sections {
            results: result.results.clone(),
            code: result.code.clone(),
            tabs: result
                .tabs
                .iter()
                .map(|tab| TabState {
                    title: tab.title.clone(),
                    url: tab.url.clone(),
                    current: tab.current,
                    crashed: tab.crashed,
                })
                .collect(),
            page: result.page.clone().map(PageState::from),
            modal: result.modal.clone(),
            snapshot: None,
            events: Vec::new(),
            error: None,
        };

        if raw_name == "browser_find" {
            sections.results = self.find_results(raw_name, arguments, &result)?;
        }

        if raw_name == "browser_tabs" {
            // The pinned server answers the tab tools with the tab list under
            // `### Result`, not under `### Open tabs`.
            if sections.results.is_empty() && !sections.tabs.is_empty() {
                sections.results = crate::render::render_tabs(&sections.tabs)
                    .lines()
                    .map(str::to_owned)
                    .collect();
            }
            sections.tabs.clear();
        }

        if let Some(snapshot) = &result.snapshot {
            match snapshot.mode {
                SnapshotMode::Inline => {
                    sections.snapshot = Some(SnapshotSection::Inline(render_yaml(&snapshot.root)));
                }
                SnapshotMode::File => {
                    let yaml = render_yaml(&snapshot.root);
                    let name = arguments
                        .get("filename")
                        .and_then(Value::as_str)
                        .map(str::to_owned)
                        .unwrap_or_else(|| timestamped_file_name("page", "yml", now));
                    let path = self.resolve_output_path(&output_dir, &name)?;
                    write_text_file(&path, &yaml).await?;
                    let link = printable_link(&path, &context.working_dir);
                    sections.snapshot = Some(SnapshotSection::File(link));
                }
                SnapshotMode::None => {}
            }
        }

        if raw_name == "browser_snapshot"
            && let Some(snapshot) = &result.snapshot
            && let Some(depth) = arguments.get("depth").and_then(Value::as_f64)
        {
            let cut = limit_depth(&snapshot.root, depth.max(0.0) as u32);
            let inline = render_yaml(&cut);
            if matches!(sections.snapshot, Some(SnapshotSection::Inline(_))) {
                sections.snapshot = Some(SnapshotSection::Inline(inline));
            }
        }

        if let Some(console) = &result.console
            && !console.fresh.is_empty()
        {
            let link_name = timestamped_file_name("console", "log", now);
            let path = self.resolve_output_path(&output_dir, &link_name)?;
            let body = render_console_log(&console.entries);
            write_text_file(&path, &body).await?;
            let link = printable_link(&path, &context.working_dir);
            sections.events.push(console_event(
                &link,
                console.fresh_from as usize,
                console.fresh_to as usize,
            ));
        }

        let mut diagnostics: Vec<Value> = Vec::new();
        let mut image_block = None;
        if let Some(image) = &result.image {
            let kind = match image.kind.as_str() {
                "fullPage" => ScreenshotKind::FullPage,
                "element" => ScreenshotKind::Element,
                _ => ScreenshotKind::Viewport,
            };
            let extension = match image.mime_type.as_str() {
                "image/jpeg" => "jpeg",
                "image/webp" => "webp",
                _ => "png",
            };
            let name = arguments
                .get("filename")
                .and_then(Value::as_str)
                .map(str::to_owned)
                .unwrap_or_else(|| timestamped_file_name("page", extension, now));
            let path = self.resolve_output_path(&output_dir, &name)?;
            let bytes = decode_base64(&image.base64).ok_or_else(|| {
                ToolError::new("BROWSER_HOST_PROTOCOL", "screenshot data was not base64")
            })?;
            write_binary_file(&path, &bytes).await?;
            let link = printable_link(&path, &context.working_dir);
            sections.results = screenshot_result_lines(&link, kind);
            let scale = arguments
                .get("scale")
                .and_then(Value::as_str)
                .unwrap_or("css");
            sections.code = screenshot_code(&link, kind, scale, extension);
            let limits = self.config.screenshot_limits;
            let oversize = image.size_bytes > limits.max_bytes
                || image.width > limits.max_width
                || image.height > limits.max_height;
            match (self.config.image_responses, oversize) {
                (ImageResponses::Allow, false) => {
                    image_block = Some(json!({
                        "type": "image",
                        "mimeType": image.mime_type,
                        "data": image.base64,
                    }));
                }
                (ImageResponses::Allow, true) => diagnostics.push(json!({
                    "type": "text",
                    "text": image_diagnostic(
                        &image.mime_type,
                        &format!(
                            "the screenshot is {}x{} at {} bytes, over the configured {}x{} and {} byte limit",
                            image.width,
                            image.height,
                            image.size_bytes,
                            limits.max_width,
                            limits.max_height,
                            limits.max_bytes
                        ),
                    ),
                })),
                (ImageResponses::Omit, _) => diagnostics.push(json!({
                    "type": "text",
                    "text": image_diagnostic(
                        &image.mime_type,
                        "image responses are omitted by the browser provider configuration",
                    ),
                })),
            }
        }

        let rendered = sections.render();
        let mut content = vec![json!({"type": "text", "text": rendered})];
        content.extend(diagnostics);
        if let Some(image) = image_block {
            content.push(image);
        }
        let value = json!({"content": content.clone()});
        let mut output = ToolOutput::new(value, content);
        output.meta = Some(json!({
            "tool": raw_name,
            "url": result.page.as_ref().map(|page| page.url.clone()),
            "snapshot": sections.snapshot.is_some(),
        }));
        Ok(output)
    }

    /// Build the `browser_find` result text.
    fn find_results(
        &self,
        raw_name: &str,
        arguments: &Value,
        result: &HostResult,
    ) -> Result<Vec<String>, ToolError> {
        let Some(snapshot) = &result.snapshot else {
            return Ok(Vec::new());
        };
        let matcher = Matcher::build(
            arguments.get("text").and_then(Value::as_str),
            arguments.get("regex").and_then(Value::as_str),
        )
        .map_err(|reason| invalid_arguments(raw_name, &reason))?;
        let matches = find(&snapshot.root, &matcher, 2);
        if matches.is_empty() {
            return Ok(vec![format!("Found 0 matches for {}.", matcher.display())]);
        }
        let noun = if matches.len() == 1 {
            "match"
        } else {
            "matches"
        };
        let mut results = vec![format!(
            "Found {} {noun} for {}:",
            matches.len(),
            matcher.display()
        )];
        for entry in matches {
            results.push(String::new());
            results.extend(entry.lines.iter().cloned());
        }
        Ok(results)
    }

    /// `--output-dir`, defaulting to the pinned server's `.playwright-mcp`.
    fn output_dir(&self, working_dir: &Path) -> PathBuf {
        default_output_dir(&self.config, working_dir)
    }

    /// Resolve a caller-named output file inside the output directory.
    fn resolve_output_path(&self, output_dir: &Path, name: &str) -> Result<PathBuf, ToolError> {
        resolve_output_path(output_dir, name)
    }
}

struct BrowserTool {
    owner: Arc<BrowserTools>,
    spec: &'static ToolSpec,
}

#[async_trait::async_trait]
impl Tool for BrowserTool {
    fn name(&self) -> &str {
        self.spec.name
    }

    fn description(&self) -> &str {
        description_for(self.spec.raw)
    }

    fn parameters(&self) -> Value {
        parameters_for(self.spec.raw)
    }

    fn output_schema(&self) -> Value {
        content_output_schema()
    }

    async fn execute(
        &self,
        arguments: &Value,
        context: &ToolContext,
    ) -> Result<ToolOutput, ToolError> {
        self.owner.execute(self.spec.raw, arguments, context).await
    }
}

/// The model-facing name for one raw tool name, if the catalog carries it.
#[must_use]
pub fn qualified_name(raw: &str) -> Option<&'static str> {
    SPECS
        .iter()
        .find(|spec| spec.raw == raw)
        .map(|spec| spec.name)
}

/// The canonical output schema shared by every browser and computer-use tool:
/// the deterministic JSON value carries the projected content blocks.
#[must_use]
pub fn content_output_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "content": {
                "type": "array",
                "items": {"type": "object", "properties": {}, "additionalProperties": true}
            }
        },
        "required": ["content"],
        "additionalProperties": false
    })
}

fn invalid_arguments(tool: &str, detail: &str) -> ToolError {
    ToolError::new(
        "INVALID_ARGS",
        format!("Invalid arguments for tool \"{tool}\": {detail}"),
    )
}

fn require_field<'a>(arguments: &'a Value, field: &str, tool: &str) -> Result<&'a str, ToolError> {
    arguments
        .get(field)
        .and_then(Value::as_str)
        .ok_or_else(|| invalid_arguments(tool, &format!("{field} must be a string")))
}

fn host_error(error: HostError) -> ToolError {
    ToolError::new(error.code, error.message)
}

fn now_millis() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis())
        .unwrap_or_default()
}

fn render_console_log(entries: &[ConsoleEntry]) -> String {
    let mut text = String::new();
    for entry in entries {
        text.push_str(&format!(
            "[{}] {} @ {}:{}\n",
            entry.level.to_uppercase(),
            entry.text,
            entry.url,
            entry.line
        ));
    }
    text
}

async fn write_text_file(path: &Path, text: &str) -> Result<(), ToolError> {
    if let Some(parent) = path.parent() {
        tokio::fs::create_dir_all(parent)
            .await
            .map_err(|error| io_error(path, &error))?;
    }
    tokio::fs::write(path, text.as_bytes())
        .await
        .map_err(|error| io_error(path, &error))
}

async fn write_binary_file(path: &Path, bytes: &[u8]) -> Result<(), ToolError> {
    if let Some(parent) = path.parent() {
        tokio::fs::create_dir_all(parent)
            .await
            .map_err(|error| io_error(path, &error))?;
    }
    tokio::fs::write(path, bytes)
        .await
        .map_err(|error| io_error(path, &error))
}

fn io_error(path: &Path, error: &std::io::Error) -> ToolError {
    ToolError::new(
        "BROWSER_OUTPUT_FAILED",
        format!("could not write {}: {error}", path.display()),
    )
}

/// `--output-dir`, defaulting to the pinned server's `.playwright-mcp`.
#[must_use]
pub fn default_output_dir(config: &BrowserConfig, working_dir: &Path) -> PathBuf {
    match &config.output_dir {
        Some(dir) if dir.is_absolute() => dir.clone(),
        Some(dir) => working_dir.join(dir),
        None => working_dir.join(".playwright-mcp"),
    }
}

/// Resolve a caller-named output file inside the output directory.
pub fn resolve_output_path(output_dir: &Path, name: &str) -> Result<PathBuf, ToolError> {
    let candidate = Path::new(name);
    if candidate.is_absolute() {
        return Ok(candidate.to_path_buf());
    }
    let normalized = name.replace('\\', "/");
    if candidate
        .components()
        .any(|component| matches!(component, std::path::Component::ParentDir))
        || normalized.split('/').any(|part| part == "..")
    {
        return Err(ToolError::new(
            "INVALID_ARGS",
            format!("output file name must stay inside the output directory: {name}"),
        ));
    }
    Ok(output_dir.join(candidate))
}

/// Decode canonical base64 (no aliases, no whitespace).
#[must_use]
pub fn decode_base64(text: &str) -> Option<Vec<u8>> {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut lookup = [255u8; 256];
    for (index, byte) in TABLE.iter().enumerate() {
        lookup[*byte as usize] = index as u8;
    }
    let bytes = text.as_bytes();
    if !bytes.len().is_multiple_of(4) {
        return None;
    }
    let mut output = Vec::with_capacity(bytes.len() / 4 * 3);
    for chunk in bytes.chunks(4) {
        let mut values = [0u8; 4];
        let mut padding = 0;
        for (index, byte) in chunk.iter().enumerate() {
            if *byte == b'=' {
                if index < 2 {
                    return None;
                }
                padding += 1;
                values[index] = 0;
                continue;
            }
            if padding > 0 {
                return None;
            }
            let value = lookup[*byte as usize];
            if value == 255 {
                return None;
            }
            values[index] = value;
        }
        output.push((values[0] << 2) | (values[1] >> 4));
        if padding < 2 {
            output.push((values[1] << 4) | (values[2] >> 2));
        }
        if padding < 1 {
            output.push((values[2] << 6) | values[3]);
        }
    }
    Some(output)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catalog_matches_the_pinned_server_listing() {
        let names = browser_tool_names();
        assert_eq!(names.len(), 24);
        assert_eq!(names[0], "browser_close");
        assert!(names.contains(&"browser_take_screenshot".to_owned()));
        assert!(names.contains(&"browser_snapshot".to_owned()));
        assert!(names.contains(&"browser_tabs".to_owned()));
        let tool = BrowserToolNameCheck;
        assert_eq!(
            tool.qualified("browser_navigate"),
            Some("mcp__playwright-mcp__browser_navigate")
        );
        assert_eq!(tool.qualified("nope"), None);
        assert_eq!(
            tool_namespace(),
            "mcp__playwright-mcp__",
            "the oracle's MCP namespace"
        );
    }

    struct BrowserToolNameCheck;
    impl BrowserToolNameCheck {
        fn qualified(&self, raw: &str) -> Option<&'static str> {
            qualified_name(raw)
        }
    }

    #[test]
    fn vision_capability_adds_only_the_mouse_group() {
        let names = vision_tool_names();
        assert_eq!(names.len(), 6);
        assert_eq!(names[0], "browser_mouse_move_xy");
        assert_eq!(names[5], "browser_mouse_wheel");
        for name in &names {
            assert!(
                !browser_tool_names().contains(name),
                "{name} is capability-gated, not default"
            );
            assert!(!description_for(name).is_empty());
            dsh_tools::assert_supported_json_schema(&parameters_for(name))
                .unwrap_or_else(|errors| panic!("{name}: {errors:?}"));
        }
        assert_eq!(
            parameters_for("browser_mouse_wheel")["required"],
            json!(["deltaX", "deltaY"])
        );
        assert_eq!(
            parameters_for("browser_mouse_drag_xy")["required"],
            json!(["startX", "startY", "endX", "endY"])
        );
        assert_eq!(
            parameters_for("browser_mouse_click_xy")["properties"]["button"]["enum"],
            json!(["left", "right", "middle"])
        );
    }

    #[test]
    fn unsupported_capability_groups_are_refused() {
        let mut config = BrowserConfig::launch_headless();
        config.caps = vec![crate::config::BrowserCapability::Vision];
        assert!(config.validate().is_ok());
        config.caps = vec![crate::config::BrowserCapability::Pdf];
        assert_eq!(
            config.validate().unwrap_err(),
            "browser capability \"pdf\" is not ported"
        );
    }

    #[test]
    fn output_schema_is_in_the_enforced_subset() {
        dsh_tools::assert_supported_json_schema(&content_output_schema()).expect("content schema");
    }

    #[test]
    fn descriptions_are_the_pinned_text() {
        assert_eq!(description_for("browser_navigate"), "Navigate to a URL");
        assert_eq!(
            description_for("browser_snapshot"),
            "Capture accessibility snapshot of the current page, this is better than screenshot"
        );
        assert_eq!(
            description_for("browser_take_screenshot"),
            "Take a screenshot of the current page. You can't perform actions based on the screenshot, use browser_snapshot for actions."
        );
        assert_eq!(
            description_for("browser_wait_for"),
            "Wait for text to appear or disappear or a specified time to pass"
        );
        for name in browser_tool_names() {
            assert!(
                !description_for(&name).is_empty(),
                "{name} has a description"
            );
        }
    }

    #[test]
    fn every_parameter_schema_is_in_the_enforced_subset() {
        for name in browser_tool_names() {
            let schema = parameters_for(&name);
            dsh_tools::assert_supported_json_schema(&schema)
                .unwrap_or_else(|errors| panic!("{name}: {errors:?}"));
        }
    }

    #[test]
    fn required_fields_match_the_pinned_server() {
        assert_eq!(
            parameters_for("browser_resize")["required"],
            json!(["width", "height"])
        );
        assert_eq!(
            parameters_for("browser_take_screenshot")["required"],
            json!(["scale"])
        );
        assert_eq!(
            parameters_for("browser_click")["required"],
            json!(["target"])
        );
        assert_eq!(
            parameters_for("browser_console_messages")["required"],
            json!(["level"])
        );
        assert_eq!(
            parameters_for("browser_select_option")["required"],
            json!(["target", "values"])
        );
        assert_eq!(
            parameters_for("browser_fill_form")["properties"]["fields"]["items"]["required"],
            json!(["target", "name", "type", "value"])
        );
        assert_eq!(
            parameters_for("browser_click")["properties"]["button"]["enum"],
            json!(["left", "right", "middle"])
        );
        assert_eq!(
            parameters_for("browser_tabs")["properties"]["action"]["enum"],
            json!(["list", "new", "close", "select"])
        );
    }

    #[test]
    fn base64_decoding_rejects_aliases_and_padding_errors() {
        assert_eq!(decode_base64("AQ=="), Some(vec![1]));
        assert_eq!(decode_base64("AAA="), Some(vec![0, 0]));
        assert_eq!(decode_base64("AAAA"), Some(vec![0, 0, 0]));
        assert_eq!(decode_base64("AQ"), None);
        assert_eq!(decode_base64("A==="), None);
        assert_eq!(decode_base64("AQ==AQ=="), Some(vec![1, 1]));
        assert_eq!(decode_base64("AA$="), None);
    }

    #[test]
    fn output_paths_stay_inside_the_output_directory() {
        let config = BrowserConfig::launch_headless();
        let base = PathBuf::from("C:\\work");
        let directory = default_output_dir(&config, &base);
        assert!(directory.ends_with(".playwright-mcp"));
        let resolved = resolve_output_path(&directory, "shot.png").expect("relative");
        assert!(resolved.ends_with("shot.png"));
        let error = resolve_output_path(&directory, "..\\escape.png").expect_err("escape");
        assert_eq!(error.code, "INVALID_ARGS");
        let config = BrowserConfig {
            output_dir: Some(PathBuf::from("out")),
            ..BrowserConfig::launch_headless()
        };
        assert!(default_output_dir(&config, &base).ends_with("out"));
    }
}
