use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use proc_macro2::{Delimiter, TokenStream, TokenTree};

use super::ui_roots::{
    CDK_DIR, KIT_COMPONENTS_DIR, RETIRED_KIT_COMPONENTS_DIR, THEME_FILE, is_business_ui_path,
    production_files, ui_source_roots,
};
use crate::Report;
use crate::token::{Source, Sources, ident, punct};

const BANS: &[(&str, &str)] = &[
    (
        "MODAL_SCRIM",
        "use `rv_components::{ModalDialog, ConfirmDialog}` instead of raw `MODAL_SCRIM` overlays",
    ),
    (
        "bounded_popover",
        "use `rv_components::AnchoredPopover` instead of legacy `bounded_popover`",
    ),
    (
        "checkbox_button",
        "use `rv_components::MonoCheckbox` instead of legacy `checkbox_button`",
    ),
    (
        "status_tag",
        "use `rv_components::StatusBadge` instead of legacy `status_tag`",
    ),
    (
        "chat_button",
        "use `rv_components::MonoButton` instead of legacy `chat_button`",
    ),
    (
        "confirm_danger_action(",
        "use `rv_components::InlineConfirm` instead of a hand-rolled inline confirmation",
    ),
    (
        "modal_scrim(",
        "use `rv_components::{ModalDialog, ConfirmDialog}` instead of painting a scrim colour",
    ),
    (
        "analyzer_config_popover",
        "use cascading `rv_components::{MonoMenu, MonoSubmenu, MonoPopupMenuItem}` instead of retired `analyzer_config_popover`",
    ),
    (
        "BlockSettingsPopover",
        "use cascading `rv_components::{MonoMenu, MonoSubmenu, MonoPopupMenuItem}` instead of retired `BlockSettingsPopover`",
    ),
    (
        "settings_entity_row(",
        "use `rv_components::EntityListRow` instead of retired `rv-plugin-api::settings::settings_entity_row`",
    ),
    (
        "settings_collection_header(",
        "use `rv_components::CollectionToolbar` instead of retired `rv-plugin-api::settings::settings_collection_header`",
    ),
    (
        "settings_detail_back_bar(",
        "use `rv_components::DetailPageScaffold` instead of retired `rv-plugin-api::settings::settings_detail_back_bar`",
    ),
    (
        "settings_loading_row(",
        "use `rv_components::LoadingRow` instead of retired `rv-plugin-api::settings::settings_loading_row`",
    ),
    (
        "analyzer_header(",
        "use `rv_components::PaneHeader` instead of retired `rv-plugin-api::realtime::analyzer_header`",
    ),
    (
        "analyzer_overflow_button(",
        "use `rv_components::OverflowMenuButton` instead of retired `rv-plugin-api::realtime::analyzer_overflow_button`",
    ),
    (
        "preview_table(",
        "use `rv_components::{DataTable, KeyValueTable}` instead of retired `rv-plugin-api::pane::preview_table`",
    ),
    (
        "MonoButtonSize",
        "use unified `rv_components::ControlSize` instead of retired `MonoButtonSize`",
    ),
    (
        "MonoInputSize",
        "use unified `rv_components::ControlSize` instead of retired `MonoInputSize`",
    ),
];

/// The sole module allowed to call `gpui_kit::deferred(...)`.
const PORTAL_FILE: &str = "crates/rv-ui-kit/src/cdk/portal.rs";

/// CDK submodules wrapped by `rv-components` that business UI crates may not import directly.
const FORBIDDEN_CDK_MODULES: &[&str] = &["overlay", "dialog", "menu", "portal"];

/// Headless WAI-ARIA roles owned by `crates/rv-ui-kit/src/cdk/` primitives (`CdkListbox`, `CdkMenu`, `CdkStepper`).
const CDK_ALLOWED_ROLES: &[&str] = &["ListBox", "Menu", "TabList", "Tab"];

/// Raw border methods banned outside `crates/rv-components/src/`.
/// Business modules compose borders exclusively through `SurfaceCard`, `SettingsCard`,
/// `Divider`, `PaneHeader`, `PaneFooter`, `CollectionCard`, `KeyValueTable`, and `DataTable`.
const RAW_BORDER_METHODS: &[&str] = &[
    "border",
    "border_1",
    "border_2",
    "border_t",
    "border_b",
    "border_l",
    "border_r",
    "border_s",
    "border_e",
    "border_t_1",
    "border_b_1",
    "border_l_1",
    "border_r_1",
];

/// The retired `mono_*` button helpers; every button is now `rv_components::MonoButton`.
const LEGACY_BUTTONS: &[&str] = &[
    "mono_button",
    "mono_icon_button",
    "mono_icon_button_without_tooltip",
    "mono_subtle_button",
    "mono_subtle_icon_button",
    "mono_compact_button",
    "mono_a11y_button",
    "mono_a11y_icon_button",
    "mono_a11y_shell",
    "mono_base_button",
    "mono_focus_base_button",
];

/// Scrim colour tokens. Only the theme (which defines them) and the Layer-2 overlay
/// components may paint a scrim; a business module that needs one wants a modal.
const SCRIM_TOKENS: &[&str] = &["scrim", "scrim_overlay"];
const SCRIM_OWNERS: &[&str] = &[THEME_FILE];

/// The only module allowed to construct `BoxShadow::new(..)`.
const ELEVATION_FILE: &str = "crates/rv-ui-kit/src/elevation.rs";

/// Retired elevation helpers; every shadow comes from `rv_ui_kit::elevation`.
const RETIRED_SHADOWS: &[&str] = &[
    "mono_composer_shadow",
    "mono_popover_shadow",
    "mono_modal_shadow",
];

/// Verified zero-growth caps for raw `.border*()` outside the component layer.
///
/// Every listed site sits below a `[DOMAIN_EXCEPTION]` comment in its source. Anything
/// else belongs in `SurfaceCard`, `SettingsCard`, `Divider`, `PaneHeader`, `PaneFooter`,
/// `SelectableCard`, `MonoSelect`, `CodeCard`, or `MonoButtonVariant::Field`.
const RAW_BORDER_EXCEPTION_CAPS: &[(&str, usize, &str)] = &[(
    "crates/rv-ui/src/dialogs/image_viewer_window.rs",
    2,
    "[DOMAIN_EXCEPTION] Full-bleed image viewer dark-chrome hairlines (toolbar pill, stage frame) that deliberately ignore the app surface palette.",
)];

// Verified zero-growth caps; never raise counts or omit the domain rationale.
const CANVAS_EXCEPTION_CAPS: &[(&str, usize, &str)] = &[
    (
        "crates/plugins/chat/src/composer.rs",
        1,
        "[DOMAIN_EXCEPTION] Measures live slash-command composer bounds (`picker_anchor`) for `AnchoredPopover::resolve_anchor`; `gpui-kit 0.11.0` `div()` exposes no layout-bounds callback.",
    ),
    (
        "crates/plugins/library/src/table/mod.rs",
        1,
        "[DOMAIN_EXCEPTION] Virtualized `TrackTableView` RTL initial horizontal scroll snap; `gpui-kit 0.11.0` `ScrollHandle` has no layout-ready callback.",
    ),
];

const RAW_ROLE_EXCEPTION_CAPS: &[(&str, usize, &str)] = &[(
    "crates/rv-ui/src/dialogs/image_viewer_window.rs",
    1,
    "[DOMAIN_EXCEPTION] Full-bleed `0x08090c` zoom/pan image viewer overlay and optional native OS window sets `Role::Dialog` directly (incompatible with `ModalDialog`'s constrained centered card).",
)];

const WATCHED_GENERIC_ROLES: &[&str] = &[
    "Dialog",
    "AlertDialog",
    "Alert",
    "ProgressIndicator",
    "Menu",
    "RadioGroup",
    "RadioButton",
    // Navigation and form controls: `NavTabs`, `tab_strip`/`strip_tab`,
    // `MonoSegmentedTabs`, `MonoMenuRow`/`AnchoredPopover` list boxes, and gpui-kit
    // `Switch`, `Checkbox` and `Slider` own these roles.
    "Tab",
    "TabList",
    "ListBox",
    "Switch",
    "CheckBox",
    "Slider",
];
const LAYER2_ROLE_HOSTS: &[&str] = &[
    "ModalDialog",
    "ConfirmDialog",
    "AnchoredPopover",
    "ContextPopup",
    "AlertBanner",
    "MonoMenuRow",
    "NavTabs",
    "UnderlineTabs",
];

#[derive(Default)]
struct Sites {
    banned: Vec<(usize, usize)>,
    gpui_component_refs: Vec<usize>,
    legacy_buttons: Vec<(usize, &'static str)>,
    scrims: Vec<(usize, &'static str)>,
    glyphs: Vec<(usize, char)>,
    deferred: Vec<usize>,
    forbidden_cdk_refs: Vec<(usize, String)>,
    canvas: Vec<usize>,
    roles: Vec<(usize, String)>,
    anchored: Vec<usize>,
    box_shadows: Vec<usize>,
    radios: Vec<usize>,
    raw_upstream_controls: Vec<(usize, &'static str, &'static str)>,
    retired_shadows: Vec<(usize, &'static str)>,
    borders: Vec<usize>,
    popup_menu_element_px: Vec<(usize, &'static str)>,
    upstream_neg_px_margin: Vec<(usize, &'static str, &'static str)>,
    uses_popover_host: bool,
    compact_select_calls: Vec<usize>,
    build_base_calls: Vec<usize>,
    mono_button_bare: Vec<usize>,
    kit_style_overrides: Vec<(usize, &'static str, String)>,
    settings_compact_forms: Vec<(usize, &'static str)>,
    settings_small_switches: Vec<usize>,
}

fn call_args(token: Option<&TokenTree>) -> bool {
    matches!(token, Some(TokenTree::Group(g)) if g.delimiter() == Delimiter::Parenthesis)
}

/// `Type::method(..)` at `i` (the path may be qualified).
fn associated_call(tokens: &[TokenTree], i: usize, type_name: &str) -> bool {
    ident(&tokens[i], type_name)
        && path_separator(&tokens[i + 1..])
        && matches!(tokens.get(i + 3), Some(TokenTree::Ident(_)))
        && call_args(tokens.get(i + 4))
}

fn preceded_by_segment(tokens: &[TokenTree], i: usize, segment: &str) -> bool {
    i >= 3 && ident(&tokens[i - 3], segment) && path_separator(&tokens[i - 2..])
}

/// Styled `gpui-base` wrappers that MUST be used via `rv-components`
/// outside `crates/rv-components/src/` so cursor, focus-halo and a11y
/// primitives stay guaranteed app-wide.
const RAW_UPSTREAM_NEW_CONTROLS: &[(&str, &str)] = &[
    (
        "Command",
        "use `rv_components::MonoCommand` instead of raw `Command::new(..)`",
    ),
    (
        "CommandGroup",
        "use `rv_components::MonoCommandGroup` instead of raw `CommandGroup::new(..)`",
    ),
    (
        "CommandItem",
        "use `rv_components::MonoCommandItem` instead of raw `CommandItem::new(..)`",
    ),
    (
        "Checkbox",
        "use `rv_components::MonoCheckbox` instead of raw `Checkbox::new(..)`",
    ),
    (
        "Switch",
        "use `rv_components::MonoSwitch` instead of raw `Switch::new(..)`",
    ),
    (
        "Progress",
        "use `rv_components::MonoProgress` instead of raw `Progress::new(..)`",
    ),
    (
        "Select",
        "use `rv_components::MonoSelect` instead of raw `Select::new(..)`",
    ),
    (
        "Button",
        "use `rv_components::{MonoButton, InteractiveSurface, StatusBarTrigger, FocusRevealLink}` instead of raw `Button::new(..)`",
    ),
];
/// `Type::method(..)` with a specific `method` name at `i` (the path may be qualified).
fn associated_call_named(tokens: &[TokenTree], i: usize, type_name: &str, method: &str) -> bool {
    ident(&tokens[i], type_name)
        && path_separator(&tokens[i + 1..])
        && tokens.get(i + 3).is_some_and(|token| ident(token, method))
        && call_args(tokens.get(i + 4))
}

/// `Type::new(..)` at `i` (the path may be qualified: `gpui_kit::base::Radio::new`).
fn associated_new(tokens: &[TokenTree], i: usize, type_name: &str) -> bool {
    associated_call_named(tokens, i, type_name, "new")
}

/// Methods inside `PopupMenuItem::element(..)` that override upstream `PopupMenu`'s
/// rem-based row height (`rems(1.625)`) or `.text_sm()` typography with fixed sizing.
const POPUP_MENU_FIXED_SIZING_METHODS: &[&str] = &["h", "min_h", "text_size"];
/// Vertical padding methods inside `PopupMenuItem::element(..)` that must take `Rems`
/// (or use zero-arg rem Tailwind helpers like `.py_0p5()`).
const POPUP_MENU_VERTICAL_PAD_METHODS: &[&str] = &["py", "pt", "pb"];
/// Margin methods whose negative arguments inside upstream rem-padded row hosts must
/// use `Rems` rather than `Pixels` / `metrics::SPACE_*`.
const NEG_MARGIN_METHODS: &[&str] = &["m", "mx", "my", "mt", "mb", "ml", "mr"];

/// Collects every `const`/`static` name declared with a `Rems` type in the file.
fn collect_rem_consts(stream: TokenStream, out: &mut BTreeSet<String>) {
    let tokens: Vec<_> = stream.into_iter().collect();
    for (i, token) in tokens.iter().enumerate() {
        if let TokenTree::Group(group) = token {
            if group.delimiter() == Delimiter::Brace {
                collect_rem_consts(group.stream(), out);
            }
            continue;
        }
        if !(ident(token, "const") || ident(token, "static")) {
            continue;
        }
        let Some(TokenTree::Ident(name)) = tokens.get(i + 1) else {
            continue;
        };
        if !tokens.get(i + 2).is_some_and(|tok| punct(tok, ':')) {
            continue;
        }
        let mut last_type_token = None;
        for tok in &tokens[i + 3..] {
            if punct(tok, '=') || punct(tok, ';') {
                break;
            }
            last_type_token = Some(tok);
        }
        if last_type_token.is_some_and(|tok| ident(tok, "Rems")) {
            out.insert(name.to_string());
        }
    }
}

fn is_rems_expr(tokens: &[TokenTree], rem_consts: &BTreeSet<String>) -> bool {
    if let [TokenTree::Group(group)] = tokens
        && group.delimiter() == Delimiter::Parenthesis
    {
        let inner: Vec<_> = group.stream().into_iter().collect();
        return is_rems_expr(&inner, rem_consts);
    }
    let mut i = usize::from(path_separator(tokens)) * 2;
    while i + 2 < tokens.len()
        && matches!(tokens[i], TokenTree::Ident(_))
        && path_separator(&tokens[i + 1..])
    {
        i += 3;
    }
    match &tokens[i..] {
        [TokenTree::Ident(name)] => rem_consts.contains(&name.to_string()),
        [TokenTree::Ident(name), arg] => (name == "rems" || name == "Rems") && call_args(Some(arg)),
        _ => false,
    }
}

fn is_negative_non_rems_arg(args: &[TokenTree], rem_consts: &BTreeSet<String>) -> bool {
    if let [TokenTree::Group(group)] = args
        && group.delimiter() == Delimiter::Parenthesis
    {
        let inner: Vec<_> = group.stream().into_iter().collect();
        return is_negative_non_rems_arg(&inner, rem_consts);
    }
    if args.first().is_some_and(|tok| punct(tok, '-')) {
        return !is_rems_expr(&args[1..], rem_consts);
    }
    let mut i = usize::from(path_separator(args)) * 2;
    while i + 2 < args.len()
        && matches!(args[i], TokenTree::Ident(_))
        && path_separator(&args[i + 1..])
    {
        i += 3;
    }
    if let [TokenTree::Ident(name), TokenTree::Group(group)] = &args[i..]
        && name == "px"
        && group.delimiter() == Delimiter::Parenthesis
    {
        return group
            .stream()
            .into_iter()
            .next()
            .is_some_and(|tok| punct(&tok, '-'));
    }
    false
}

fn scan_popup_menu_element(stream: TokenStream, rem_consts: &BTreeSet<String>, sites: &mut Sites) {
    let tokens: Vec<_> = stream.into_iter().collect();
    for (i, token) in tokens.iter().enumerate() {
        match token {
            TokenTree::Group(group) => scan_popup_menu_element(group.stream(), rem_consts, sites),
            TokenTree::Ident(name)
                if i > 0
                    && punct(&tokens[i - 1], '.')
                    && let Some(TokenTree::Group(group)) = tokens.get(i + 1)
                    && group.delimiter() == Delimiter::Parenthesis =>
            {
                let args: Vec<_> = group.stream().into_iter().collect();
                if args.is_empty() {
                    continue;
                }
                let line = name.span().start().line;
                if let Some(&method) = POPUP_MENU_FIXED_SIZING_METHODS
                    .iter()
                    .find(|method| name == *method)
                {
                    sites.popup_menu_element_px.push((line, method));
                } else if let Some(&method) = POPUP_MENU_VERTICAL_PAD_METHODS
                    .iter()
                    .find(|method| name == *method)
                    && !is_rems_expr(&args, rem_consts)
                {
                    sites.popup_menu_element_px.push((line, method));
                } else if let Some(&method) =
                    NEG_MARGIN_METHODS.iter().find(|method| name == *method)
                    && is_negative_non_rems_arg(&args, rem_consts)
                {
                    sites
                        .upstream_neg_px_margin
                        .push((line, method, "PopupMenuItem::element(..)"));
                }
            }
            _ => {}
        }
    }
}

fn scan_upstream_neg_margins(
    stream: TokenStream,
    context: &'static str,
    rem_consts: &BTreeSet<String>,
    sites: &mut Sites,
) {
    let tokens: Vec<_> = stream.into_iter().collect();
    for (i, token) in tokens.iter().enumerate() {
        match token {
            TokenTree::Group(group) => {
                scan_upstream_neg_margins(group.stream(), context, rem_consts, sites);
            }
            TokenTree::Ident(name)
                if i > 0
                    && punct(&tokens[i - 1], '.')
                    && let Some(TokenTree::Group(group)) = tokens.get(i + 1)
                    && group.delimiter() == Delimiter::Parenthesis =>
            {
                let args: Vec<_> = group.stream().into_iter().collect();
                if let Some(&method) = NEG_MARGIN_METHODS.iter().find(|method| name == *method)
                    && is_negative_non_rems_arg(&args, rem_consts)
                {
                    sites
                        .upstream_neg_px_margin
                        .push((name.span().start().line, method, context));
                }
            }
            _ => {}
        }
    }
}

fn scan_chained_method_args(
    tokens: &[TokenTree],
    mut j: usize,
    context: &'static str,
    rem_consts: &BTreeSet<String>,
    sites: &mut Sites,
) {
    while j + 1 < tokens.len() && punct(&tokens[j], '.') {
        if !matches!(tokens[j + 1], TokenTree::Ident(_)) {
            break;
        }
        j += 2;
        if path_separator(&tokens[j..]) && tokens.get(j + 2).is_some_and(|tok| punct(tok, '<')) {
            j += 3;
            let mut depth = 1usize;
            while j < tokens.len() && depth > 0 {
                if punct(&tokens[j], '<') {
                    depth += 1;
                } else if punct(&tokens[j], '>') {
                    depth -= 1;
                }
                j += 1;
            }
        }
        let Some(TokenTree::Group(args)) = tokens.get(j) else {
            break;
        };
        if args.delimiter() != Delimiter::Parenthesis {
            break;
        }
        scan_upstream_neg_margins(args.stream(), context, rem_consts, sites);
        j += 1;
    }
}

fn assigned_local_before(stmt: &[TokenTree]) -> Option<String> {
    if !stmt.first().is_some_and(|tok| ident(tok, "let")) {
        return None;
    }
    let (name, rest) = binding_name(&stmt[1..])?;
    if rest.last().is_some_and(|tok| punct(tok, '=')) {
        Some(name.to_string())
    } else {
        None
    }
}

fn scan_upstream_rem_hosts(stream: TokenStream, rem_consts: &BTreeSet<String>, sites: &mut Sites) {
    let tokens: Vec<_> = stream.into_iter().collect();
    let mut cmd_vars: BTreeMap<String, &'static str> = BTreeMap::new();
    let mut stmt_start = 0;
    for (i, token) in tokens.iter().enumerate() {
        match token {
            TokenTree::Group(group) => {
                scan_upstream_rem_hosts(group.stream(), rem_consts, sites);
                if group.delimiter() == Delimiter::Brace {
                    stmt_start = i + 1;
                }
            }
            TokenTree::Punct(_) if punct(token, ';') => {
                let stmt = &tokens[stmt_start..i];
                if stmt.first().is_some_and(|tok| ident(tok, "let"))
                    && let Some((name, _)) = binding_name(&stmt[1..])
                    && !stmt.iter().enumerate().any(|(k, _)| {
                        associated_new(stmt, k, "CommandItem")
                            || associated_new(stmt, k, "MonoCommandItem")
                    })
                {
                    cmd_vars.remove(&name.to_string());
                }
                stmt_start = i + 1;
            }
            TokenTree::Ident(name) => {
                if associated_call_named(&tokens, i, "PopupMenuItem", "element")
                    && let Some(TokenTree::Group(args)) = tokens.get(i + 4)
                {
                    scan_popup_menu_element(args.stream(), rem_consts, sites);
                }
                if associated_new(&tokens, i, "CommandItem")
                    || associated_new(&tokens, i, "MonoCommandItem")
                {
                    let context = if name == "CommandItem" {
                        "CommandItem::new(..)"
                    } else {
                        "MonoCommandItem::new(..)"
                    };
                    scan_chained_method_args(&tokens, i + 5, context, rem_consts, sites);
                    if let Some(var) = assigned_local_before(&tokens[stmt_start..i]) {
                        cmd_vars.insert(var, context);
                    }
                } else if !(i > 0
                    && (punct(&tokens[i - 1], '.') || (i >= 2 && path_separator(&tokens[i - 2..]))))
                    && let Some(&context) = cmd_vars.get(&name.to_string())
                    && tokens.get(i + 1).is_some_and(|tok| punct(tok, '.'))
                {
                    scan_chained_method_args(&tokens, i + 1, context, rem_consts, sites);
                }
                if name == "impl" {
                    let mut angle_depth = 0usize;
                    let mut in_where = false;
                    let mut is_select_item_impl = false;
                    for (j, tok) in tokens.iter().enumerate().skip(i + 1) {
                        match tok {
                            TokenTree::Group(group) if group.delimiter() == Delimiter::Brace => {
                                if is_select_item_impl {
                                    scan_upstream_neg_margins(
                                        group.stream(),
                                        "impl SelectItem",
                                        rem_consts,
                                        sites,
                                    );
                                }
                                break;
                            }
                            TokenTree::Punct(_) if punct(tok, ';') => break,
                            TokenTree::Punct(_) if punct(tok, '<') => angle_depth += 1,
                            TokenTree::Punct(_) if punct(tok, '>') => {
                                angle_depth = angle_depth.saturating_sub(1);
                            }
                            TokenTree::Ident(id) if angle_depth == 0 => {
                                if id == "where" {
                                    in_where = true;
                                } else if !in_where
                                    && id == "SelectItem"
                                    && tokens.get(j + 1).is_some_and(|next| ident(next, "for"))
                                {
                                    is_select_item_impl = true;
                                }
                            }
                            _ => {}
                        }
                    }
                }
            }
            _ => {}
        }
    }
}

fn scan_primitives(stream: TokenStream, sites: &mut Sites) {
    let tokens: Vec<_> = stream.into_iter().collect();
    for (i, token) in tokens.iter().enumerate() {
        match token {
            TokenTree::Group(group) => scan_primitives(group.stream(), sites),
            TokenTree::Ident(name) => {
                let line = name.span().start().line;
                if name == "gpui_component"
                    || (name == "gpui_kit"
                        && path_separator(&tokens[i + 1..])
                        && tokens.get(i + 3).is_some_and(|tok| ident(tok, "component")))
                {
                    sites.gpui_component_refs.push(line);
                }
                let direct_call =
                    call_args(tokens.get(i + 1)) && !(i > 0 && punct(&tokens[i - 1], '.'));
                for (ban, &(pattern, _)) in BANS.iter().enumerate() {
                    let matches = if let Some(function) = pattern.strip_suffix('(') {
                        name == function && direct_call
                    } else {
                        name == pattern
                    };
                    if matches {
                        sites.banned.push((line, ban));
                    }
                }
                if name == "deferred" && direct_call {
                    sites.deferred.push(line);
                }
                if name == "canvas" && direct_call {
                    sites.canvas.push(line);
                }
                if name == "anchored" && direct_call {
                    sites.anchored.push(line);
                }
                if RAW_BORDER_METHODS.iter().any(|m| name == m)
                    && call_args(tokens.get(i + 1))
                    && i > 0
                    && punct(&tokens[i - 1], '.')
                {
                    sites.borders.push(line);
                }
                if associated_new(&tokens, i, "BoxShadow") {
                    sites.box_shadows.push(line);
                }
                if associated_new(&tokens, i, "Radio") {
                    sites.radios.push(line);
                }
                for &(ty, guidance) in RAW_UPSTREAM_NEW_CONTROLS {
                    if associated_new(&tokens, i, ty)
                        && !(ty == "Command" && preceded_by_segment(&tokens, i, "process"))
                    {
                        sites.raw_upstream_controls.push((line, ty, guidance));
                    }
                }
                if associated_call(&tokens, i, "PopupMenuItem") {
                    sites.raw_upstream_controls.push((
                        line,
                        "PopupMenuItem",
                        "use `rv_components::MonoPopupMenuItem` instead of raw `PopupMenuItem::*`",
                    ));
                }
                if i > 0
                    && punct(&tokens[i - 1], '.')
                    && name == "build_base"
                    && call_args(tokens.get(i + 1))
                {
                    sites.build_base_calls.push(line);
                }
                if associated_call_named(&tokens, i, "MonoButton", "bare") {
                    sites.mono_button_bare.push(line);
                }
                if name == "AnchoredPopover" || name == "BlockSettingsPopover" {
                    sites.uses_popover_host = true;
                }
                if (name == "compact_select" || name == "compact_select_end")
                    && call_args(tokens.get(i + 1))
                {
                    sites.compact_select_calls.push(line);
                }
                if let Some(legacy) = LEGACY_BUTTONS.iter().find(|legacy| name == *legacy) {
                    sites.legacy_buttons.push((line, legacy));
                }
                if let Some(retired) = RETIRED_SHADOWS.iter().find(|helper| name == *helper) {
                    sites.retired_shadows.push((line, retired));
                }
                // A token read (`theme.scrim`), not a local of the same name or a method.
                let field = i > 0 && punct(&tokens[i - 1], '.') && !call_args(tokens.get(i + 1));
                if field && let Some(scrim) = SCRIM_TOKENS.iter().find(|token| name == *token) {
                    sites.scrims.push((line, scrim));
                }
            }
            TokenTree::Literal(literal) => {
                let text = literal
                    .span()
                    .source_text()
                    .unwrap_or_else(|| literal.to_string());
                // proc_macro2 represents doc comments as synthetic #[doc = "..."] literals.
                if text.starts_with("//") || text.starts_with("/*") {
                    continue;
                }
                let mut line = literal.span().start().line;
                for ch in text.chars() {
                    if ch == '☑' || ch == '☐' {
                        sites.glyphs.push((line, ch));
                    } else if ch == '\n' {
                        line += 1;
                    }
                }
            }
            TokenTree::Punct(_) => {}
        }
    }
}

fn path_separator(tokens: &[TokenTree]) -> bool {
    matches!(tokens, [a, b, ..] if punct(a, ':') && punct(b, ':'))
}

fn host_path_len(tokens: &[TokenTree]) -> Option<usize> {
    let mut i = 0;
    if tokens.get(i).is_some_and(|token| {
        ["crate", "super", "rv_components"]
            .iter()
            .any(|name| ident(token, name))
    }) && path_separator(&tokens[i + 1..])
    {
        i += 3;
    }
    if let Some(TokenTree::Ident(module)) = tokens.get(i)
        && module
            .to_string()
            .chars()
            .all(|ch| ch.is_ascii_lowercase() || ch.is_ascii_digit() || ch == '_')
        && path_separator(&tokens[i + 1..])
    {
        i += 3;
    }
    tokens
        .get(i)
        .filter(|token| LAYER2_ROLE_HOSTS.iter().any(|host| ident(token, host)))?;
    Some(i + 1)
}

fn is_host_type(mut tokens: &[TokenTree]) -> bool {
    if tokens.first().is_some_and(|token| punct(token, '&')) {
        tokens = &tokens[1..];
        if matches!(tokens, [quote, TokenTree::Ident(_), ..] if punct(quote, '\'')) {
            tokens = &tokens[2..];
        }
        if tokens.first().is_some_and(|token| ident(token, "mut")) {
            tokens = &tokens[1..];
        }
    }
    host_path_len(tokens).is_some_and(|end| {
        end == tokens.len() || tokens.get(end).is_some_and(|token| punct(token, '<'))
    })
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Binding {
    Unknown,
    Host,
    TypedHost,
}

fn is_host_receiver(tokens: &[TokenTree], vars: &BTreeMap<String, Binding>) -> bool {
    let mut i = if let Some(end) = host_path_len(tokens) {
        if !path_separator(&tokens[end..])
            || !matches!(tokens.get(end + 2), Some(TokenTree::Ident(_)))
            || !call_args(tokens.get(end + 3))
        {
            return false;
        }
        end + 4
    } else if let Some(TokenTree::Ident(name)) = tokens.first()
        && vars
            .get(&name.to_string())
            .is_some_and(|binding| *binding != Binding::Unknown)
    {
        1
    } else {
        return false;
    };
    while i < tokens.len() {
        // A field or unrelated expression is not proof that the receiver is a Layer-2 host.
        if !punct(&tokens[i], '.')
            || !matches!(tokens.get(i + 1), Some(TokenTree::Ident(_)))
            || !call_args(tokens.get(i + 2))
        {
            return false;
        }
        i += 3;
    }
    true
}

fn binding_name(tokens: &[TokenTree]) -> Option<(&proc_macro2::Ident, &[TokenTree])> {
    let tokens = if tokens.first().is_some_and(|token| ident(token, "mut")) {
        &tokens[1..]
    } else {
        tokens
    };
    let [TokenTree::Ident(name), rest @ ..] = tokens else {
        return None;
    };
    Some((name, rest))
}

fn record_binding(tokens: &[TokenTree], vars: &mut BTreeMap<String, Binding>) {
    let is_let = tokens.first().is_some_and(|token| ident(token, "let"));
    let Some((name, rest)) = binding_name(if is_let { &tokens[1..] } else { tokens }) else {
        return;
    };
    if !is_let && vars.get(&name.to_string()) == Some(&Binding::TypedHost) {
        return;
    }
    if let Some(eq) = rest.iter().position(|token| punct(token, '=')) {
        if !is_let && eq != 0 {
            return;
        }
        let typed = is_let
            && rest.first().is_some_and(|token| punct(token, ':'))
            && is_host_type(&rest[1..eq]);
        let binding = if typed {
            Binding::TypedHost
        } else if is_host_receiver(&rest[eq + 1..], vars) {
            Binding::Host
        } else {
            Binding::Unknown
        };
        vars.insert(name.to_string(), binding);
    } else if is_let {
        let host = rest.first().is_some_and(|token| punct(token, ':')) && is_host_type(&rest[1..]);
        vars.insert(
            name.to_string(),
            if host {
                Binding::TypedHost
            } else {
                Binding::Unknown
            },
        );
    }
}

fn bind_parameters(tokens: &[TokenTree], vars: &mut BTreeMap<String, Binding>) {
    for param in tokens.split(|token| punct(token, ',')) {
        if let Some((name, rest)) = binding_name(param) {
            let host =
                rest.first().is_some_and(|token| punct(token, ':')) && is_host_type(&rest[1..]);
            vars.insert(
                name.to_string(),
                if host {
                    Binding::TypedHost
                } else {
                    Binding::Unknown
                },
            );
        }
    }
}

fn closure_body(
    tokens: &[TokenTree],
    host: bool,
    vars: &mut BTreeMap<String, Binding>,
) -> Option<usize> {
    let start = usize::from(tokens.first().is_some_and(|token| ident(token, "move")));
    if !tokens.get(start).is_some_and(|token| punct(token, '|')) {
        return None;
    }
    let end = start
        + 1
        + tokens[start + 1..]
            .iter()
            .position(|token| punct(token, '|'))?;
    for (i, param) in tokens[start + 1..end]
        .split(|token| punct(token, ','))
        .enumerate()
    {
        if let Some((name, rest)) = binding_name(param) {
            let typed =
                rest.first().is_some_and(|token| punct(token, ':')) && is_host_type(&rest[1..]);
            let binding = if typed {
                Binding::TypedHost
            } else if host && i == 0 {
                Binding::Host
            } else {
                Binding::Unknown
            };
            vars.insert(name.to_string(), binding);
        }
    }
    Some(end + 1)
}

fn scan_roles(
    tokens: &[TokenTree],
    inherited: &BTreeMap<String, Binding>,
    role_arg: bool,
    when_host: bool,
    hits: &mut Vec<(usize, String)>,
) {
    let mut vars = inherited.clone();
    let mut expr_vars = vars.clone();
    let mut expr_start = 0;
    let mut stmt_start = 0;
    let mut initialize_expr = true;
    for (i, token) in tokens.iter().enumerate() {
        if initialize_expr {
            initialize_expr = false;
            expr_vars = vars.clone();
            if let Some(body) = closure_body(&tokens[i..], when_host, &mut expr_vars) {
                expr_start = i + body;
            }
        }
        if ident(token, "Role")
            && path_separator(&tokens[i + 1..])
            && let Some(TokenTree::Ident(role)) = tokens.get(i + 3)
            && WATCHED_GENERIC_ROLES.iter().any(|name| role == name)
            && !role_arg
        {
            hits.push((token.span().start().line, role.to_string()));
        }
        if let TokenTree::Group(group) = token {
            let method_host = i >= expr_start + 2
                && punct(&tokens[i - 2], '.')
                && is_host_receiver(&tokens[expr_start..i - 2], &expr_vars);
            let is_role = method_host && ident(&tokens[i - 1], "role");
            let is_when = method_host
                && (ident(&tokens[i - 1], "when") || ident(&tokens[i - 1], "when_some"));
            let mut child_vars = expr_vars.clone();
            if group.delimiter() == Delimiter::Brace
                && let Some(function) = tokens[stmt_start..i]
                    .iter()
                    .position(|token| ident(token, "fn"))
                && let Some(TokenTree::Group(params)) = tokens[stmt_start + function..i]
                    .iter()
                    .find(|token| call_args(Some(token)))
            {
                bind_parameters(
                    &params.stream().into_iter().collect::<Vec<_>>(),
                    &mut child_vars,
                );
            }
            scan_roles(
                &group.stream().into_iter().collect::<Vec<_>>(),
                &child_vars,
                group.delimiter() == Delimiter::Parenthesis && is_role,
                group.delimiter() == Delimiter::Parenthesis && is_when,
                hits,
            );
            if group.delimiter() == Delimiter::Brace {
                stmt_start = i + 1;
                expr_start = i + 1;
                initialize_expr = true;
            }
        } else if punct(token, ';') {
            record_binding(&tokens[stmt_start..i], &mut vars);
            stmt_start = i + 1;
            expr_start = i + 1;
            initialize_expr = true;
        } else if (punct(token, ',') && i >= expr_start)
            || (punct(token, '=')
                && !(i > 0
                    && ['=', '!', '<', '>']
                        .iter()
                        .any(|ch| punct(&tokens[i - 1], *ch)))
                && !tokens
                    .get(i + 1)
                    .is_some_and(|next| punct(next, '=') || punct(next, '>')))
        {
            expr_start = i + 1;
            initialize_expr = true;
        }
    }
}

fn check_cdk_tail(tokens: &[TokenTree], hits: &mut Vec<(usize, String)>) {
    let Some(cdk_tok) = tokens.first() else {
        return;
    };
    let line = cdk_tok.span().start().line;
    if !path_separator(&tokens[1..]) {
        hits.push((line, "cdk".to_owned()));
        return;
    }
    match tokens.get(3) {
        Some(TokenTree::Ident(seg)) if FORBIDDEN_CDK_MODULES.iter().any(|m| seg == m) => {
            hits.push((seg.span().start().line, seg.to_string()));
        }
        Some(TokenTree::Punct(p)) if p.as_char() == '*' => {
            hits.push((p.span().start().line, "*".to_owned()));
        }
        Some(TokenTree::Group(group)) if group.delimiter() == Delimiter::Brace => {
            let inner: Vec<_> = group.stream().into_iter().collect();
            for item in inner.split(|tok| punct(tok, ',')) {
                match item.first() {
                    Some(TokenTree::Ident(seg))
                        if seg == "self" || FORBIDDEN_CDK_MODULES.iter().any(|m| seg == m) =>
                    {
                        hits.push((seg.span().start().line, seg.to_string()));
                    }
                    Some(TokenTree::Punct(p)) if p.as_char() == '*' => {
                        hits.push((p.span().start().line, "*".to_owned()));
                    }
                    _ => {}
                }
            }
        }
        _ => {}
    }
}

fn scan_forbidden_cdk_refs(stream: TokenStream, hits: &mut Vec<(usize, String)>) {
    let tokens: Vec<_> = stream.into_iter().collect();
    for (i, token) in tokens.iter().enumerate() {
        if let TokenTree::Group(group) = token {
            scan_forbidden_cdk_refs(group.stream(), hits);
        }
        if ident(token, "rv_ui_kit") && path_separator(&tokens[i + 1..]) {
            match tokens.get(i + 3) {
                Some(tok) if ident(tok, "cdk") => {
                    check_cdk_tail(&tokens[i + 3..], hits);
                }
                Some(TokenTree::Group(group)) if group.delimiter() == Delimiter::Brace => {
                    let inner: Vec<_> = group.stream().into_iter().collect();
                    for item in inner.split(|tok| punct(tok, ',')) {
                        if item.first().is_some_and(|tok| ident(tok, "cdk")) {
                            check_cdk_tail(item, hits);
                        }
                    }
                }
                _ => {}
            }
        }
    }
}

fn scan(source: &Source, in_settings: bool) -> Sites {
    let tokens = source.production_tokens();
    let mut sites = Sites::default();
    let mut rem_consts = BTreeSet::new();
    collect_rem_consts(tokens.clone(), &mut rem_consts);
    scan_primitives(tokens.clone(), &mut sites);
    scan_forbidden_cdk_refs(tokens.clone(), &mut sites.forbidden_cdk_refs);
    scan_upstream_rem_hosts(tokens.clone(), &rem_consts, &mut sites);
    scan_kit_control_chains(tokens.clone(), in_settings, &BTreeMap::new(), &mut sites);
    scan_roles(
        &tokens.into_iter().collect::<Vec<_>>(),
        &BTreeMap::new(),
        false,
        false,
        &mut sites.roles,
    );
    sites.banned.sort_by_key(|&(line, ban)| (ban, line));
    sites.popup_menu_element_px.sort_unstable();
    sites.popup_menu_element_px.dedup();
    sites.upstream_neg_px_margin.sort_unstable();
    sites.upstream_neg_px_margin.dedup();
    sites
}

const KIT_CHAIN_ROOTS: &[&str] = &[
    "MonoButton",
    "MonoInput",
    "MonoSelect",
    "MonoDropdownSelect",
    "MonoSegmentedTabs",
    "MonoNumberInput",
    "MonoToggleChip",
    "MonoSwitch",
];

const KIT_STYLE_OVERRIDE_METHODS: &[&str] = &[
    "h",
    "min_h",
    "max_h",
    "h_full",
    "py",
    "pt",
    "pb",
    "text_size",
    "text_xs",
    "text_sm",
    "text_base",
    "text_lg",
];

const SETTINGS_FORM_CONTROLS: &[&str] = &[
    "MonoInput",
    "MonoSelect",
    "MonoDropdownSelect",
    "MonoSegmentedTabs",
    "MonoNumberInput",
];

fn is_control_size_compact(stream: TokenStream) -> bool {
    let tokens: Vec<_> = stream.into_iter().collect();
    tokens.windows(4).any(|w| {
        ident(&w[0], "ControlSize")
            && punct(&w[1], ':')
            && punct(&w[2], ':')
            && ident(&w[3], "Compact")
    })
}

fn kit_root_at(tokens: &[TokenTree], i: usize) -> Option<&'static str> {
    KIT_CHAIN_ROOTS
        .iter()
        .copied()
        .find(|root| associated_call(tokens, i, root))
}

fn scan_kit_chain(
    tokens: &[TokenTree],
    mut j: usize,
    root: &'static str,
    in_settings: bool,
    sites: &mut Sites,
) {
    while j + 1 < tokens.len() && punct(&tokens[j], '.') {
        let TokenTree::Ident(method_ident) = &tokens[j + 1] else {
            break;
        };
        let mut next = j + 2;
        if path_separator(&tokens[next..])
            && tokens.get(next + 2).is_some_and(|tok| punct(tok, '<'))
        {
            next += 3;
            let mut depth = 1usize;
            while next < tokens.len() && depth > 0 {
                if punct(&tokens[next], '<') {
                    depth += 1;
                } else if punct(&tokens[next], '>') {
                    depth -= 1;
                }
                next += 1;
            }
        }
        let Some(TokenTree::Group(args)) = tokens.get(next) else {
            break;
        };
        if args.delimiter() != Delimiter::Parenthesis {
            break;
        }
        let method_name = method_ident.to_string();
        let line = method_ident.span().start().line;
        if KIT_STYLE_OVERRIDE_METHODS.iter().any(|m| *m == method_name) {
            sites.kit_style_overrides.push((line, root, method_name));
        } else if in_settings {
            if method_name == "size"
                && SETTINGS_FORM_CONTROLS.contains(&root)
                && is_control_size_compact(args.stream())
            {
                sites.settings_compact_forms.push((line, root));
            } else if method_name == "small" && root == "MonoSwitch" {
                sites.settings_small_switches.push(line);
            }
        }
        j = next + 1;
    }
}

fn scan_kit_control_chains(
    stream: TokenStream,
    in_settings: bool,
    outer_vars: &BTreeMap<String, &'static str>,
    sites: &mut Sites,
) {
    let tokens: Vec<_> = stream.into_iter().collect();
    let mut vars = outer_vars.clone();
    let mut stmt_start = 0;
    for (i, token) in tokens.iter().enumerate() {
        match token {
            TokenTree::Group(group) => {
                scan_kit_control_chains(group.stream(), in_settings, &vars, sites);
                if group.delimiter() == Delimiter::Brace {
                    stmt_start = i + 1;
                }
            }
            TokenTree::Punct(_) if punct(token, ';') => {
                let stmt = &tokens[stmt_start..i];
                if stmt.first().is_some_and(|tok| ident(tok, "let"))
                    && let Some((name, _)) = binding_name(&stmt[1..])
                    && !stmt
                        .iter()
                        .enumerate()
                        .any(|(k, _)| kit_root_at(stmt, k).is_some())
                {
                    vars.remove(&name.to_string());
                }
                stmt_start = i + 1;
            }
            TokenTree::Ident(name) => {
                if let Some(root) = kit_root_at(&tokens, i) {
                    scan_kit_chain(&tokens, i + 5, root, in_settings, sites);
                    if let Some(var) = assigned_local_before(&tokens[stmt_start..i]) {
                        vars.insert(var, root);
                    }
                } else if !(i > 0
                    && (punct(&tokens[i - 1], '.') || (i >= 2 && path_separator(&tokens[i - 2..]))))
                    && let Some(&root) = vars.get(&name.to_string())
                    && tokens.get(i + 1).is_some_and(|tok| punct(tok, '.'))
                {
                    scan_kit_chain(&tokens, i + 1, root, in_settings, sites);
                }
            }
            _ => {}
        }
    }
}

fn check_caps(root: &Path, path: &Path, sites: &Sites, report: &mut Report) {
    let rel = path.strip_prefix(root).unwrap_or(path);
    for (is_canvas, caps, lines) in [
        (true, CANVAS_EXCEPTION_CAPS, sites.canvas.clone()),
        (
            false,
            RAW_ROLE_EXCEPTION_CAPS,
            sites.roles.iter().map(|(line, _)| *line).collect(),
        ),
    ] {
        let Some(&first) = lines.first() else {
            continue;
        };
        let count = lines.len();
        let desc = if is_canvas {
            format!(
                "line(s) {}",
                lines
                    .iter()
                    .map(usize::to_string)
                    .collect::<Vec<_>>()
                    .join(", ")
            )
        } else {
            sites
                .roles
                .iter()
                .map(|(line, role)| format!("Role::{role}@{line}"))
                .collect::<Vec<_>>()
                .join(", ")
        };
        if let Some(&(_, cap, rationale)) = caps.iter().find(|(name, _, _)| rel == Path::new(name))
        {
            if count > cap {
                let label = if is_canvas {
                    "raw `canvas(`"
                } else {
                    "raw generic Role"
                };
                report.error(
                    root,
                    path,
                    lines[count - 1],
                    format!("{label} count {count} exceeds strict cap {cap} ({desc}; {rationale})"),
                );
            }
        } else if is_canvas {
            report.error(root, path, first, format!("unallowlisted raw `canvas(` call(s) (count={count}, {desc}); use `gpui-kit` / `rv_components` or document a `[DOMAIN_EXCEPTION]` if strictly impossible"));
        } else {
            report.error(root, path, first, format!("unallowlisted raw generic `Role::{}` ({desc}); use `rv_components::{{ModalDialog, ConfirmDialog, AlertBanner, ContextPopup, AnchoredPopover, MonoMenuRow, NavTabs, tab_strip, strip_tab, MonoSegmentedTabs}}` or gpui-kit `Switch`/`Checkbox`/`Slider`", sites.roles[0].1));
        }
    }
}

fn check_deferred(root: &Path, path: &Path, sites: &Sites, report: &mut Report) {
    if sites.deferred.is_empty() {
        return;
    }
    let rel = path.strip_prefix(root).unwrap_or(path);
    if rel == Path::new(PORTAL_FILE) {
        return;
    }
    for &line in &sites.deferred {
        report.error(
            root,
            path,
            line,
            "forbidden legacy/raw UI primitive `deferred(`; use `rv_ui_kit::cdk::portal::ElementPortal` (inside `rv-components`) or `rv_components::{ModalDialog, AnchoredPopover, ContextPopup}` instead of raw `deferred(...)`",
        );
    }
}

fn check_border_caps(root: &Path, path: &Path, sites: &Sites, report: &mut Report) {
    let Some(&first) = sites.borders.first() else {
        return;
    };
    let rel = path.strip_prefix(root).unwrap_or(path);
    let count = sites.borders.len();
    match RAW_BORDER_EXCEPTION_CAPS
        .iter()
        .find(|(name, _, _)| rel == Path::new(name))
    {
        Some(&(_, cap, rationale)) if count > cap => report.error(
            root,
            path,
            sites.borders[count - 1],
            format!("raw `.border*()` count {count} exceeds strict cap {cap} ({rationale})"),
        ),
        Some(_) => {}
        None => report.error(
            root,
            path,
            first,
            format!("unallowlisted raw `.border*()` (count={count}); use `SurfaceCard`, `SettingsCard`, `Divider`, `PaneHeader`, `PaneFooter`, `SelectableCard`, `MonoSelect`, `CodeCard`, or `MonoButtonVariant::Field`, or document a `[DOMAIN_EXCEPTION]` cap"),
        ),
    }
}

pub(crate) fn check(sources: &Sources, report: &mut Report) {
    let root = &sources.root;
    let ui_roots = ui_source_roots(sources);
    let Some(files) = production_files(sources, &ui_roots, "missing directory", report) else {
        return;
    };
    let mut saw_retired_components = false;
    let mut counts = BTreeMap::new();
    for (path, source) in files {
        let rel = path.strip_prefix(root).unwrap_or(path);
        if rel.starts_with(RETIRED_KIT_COMPONENTS_DIR) {
            saw_retired_components = true;
            report.error(
                root,
                path,
                1,
                "retired `crates/rv-ui-kit/src/components/` module; move styled components to `crates/rv-components/src/`",
            );
            continue;
        }
        let in_components = rel.starts_with(KIT_COMPONENTS_DIR);
        let in_cdk = rel.starts_with(CDK_DIR);
        let rel_str = rel.to_string_lossy();
        let in_settings = rel_str.starts_with("crates/rv-ui/src/settings/")
            || (rel_str.starts_with("crates/plugins/") && rel_str.contains("/src/settings"));
        let mut sites = scan(source, in_settings);
        if in_cdk {
            sites
                .roles
                .retain(|(_, role)| !CDK_ALLOWED_ROLES.contains(&role.as_str()));
        }
        for &line in &sites.gpui_component_refs {
            report.error(
                root,
                path,
                line,
                "forbidden `gpui-component` (`gpui_component` / `gpui_kit::component`) reference; Reelvox UI v2 builds exclusively on `GPUI + gpui_kit::base + rv_ui_kit`",
            );
        }
        if is_business_ui_path(&rel_str) {
            for (line, module) in &sites.forbidden_cdk_refs {
                let message = if matches!(module.as_str(), "cdk" | "self" | "*") {
                    format!(
                        "forbidden direct `rv_ui_kit::cdk` import (`{module}`) outside `rv-components`/`rv-ui-kit`; compose UI via `rv_components` instead of bypassing to `cdk::{{overlay, dialog, menu, portal}}`"
                    )
                } else {
                    format!(
                        "forbidden direct `rv_ui_kit::cdk::{module}` reference outside `rv-components`/`rv-ui-kit`; compose UI via `rv_components` instead"
                    )
                };
                report.error(root, path, *line, message);
            }
        }
        check_deferred(root, path, &sites, report);
        if !in_components {
            for &(line, ban) in &sites.banned {
                let (pattern, guidance) = BANS[ban];
                report.error(
                    root,
                    path,
                    line,
                    format!("forbidden legacy/raw UI primitive `{pattern}`; {guidance}"),
                );
            }
            for &(line, legacy) in &sites.legacy_buttons {
                report.error(
                    root,
                    path,
                    line,
                    format!("retired button helper `{legacy}`; build every button with `rv_components::MonoButton`"),
                );
            }
            if !SCRIM_OWNERS.iter().any(|owner| rel == Path::new(owner)) {
                for &(line, scrim) in &sites.scrims {
                    report.error(
                        root,
                        path,
                        line,
                        format!("scrim colour `{scrim}` outside the theme and Layer-2 overlays; use `rv_components::{{ModalDialog, ConfirmDialog}}`"),
                    );
                }
            }
            for &(line, glyph) in &sites.glyphs {
                report.error(root, path, line, format!("forbidden unicode checkbox glyph `'{glyph}'`; use `rv_components::MonoCheckbox`"));
            }
            check_caps(root, path, &sites, report);
            check_border_caps(root, path, &sites, report);
        }
        for &line in &sites.anchored {
            report.error(
                root,
                path,
                line,
                "forbidden legacy/raw UI primitive `anchored(`; use `Positioner::corner` through `rv_components::{AnchoredPopover, ContextPopup, TrackSlider}`",
            );
        }
        if rel != Path::new(ELEVATION_FILE) {
            for &line in &sites.box_shadows {
                report.error(
                    root,
                    path,
                    line,
                    "raw `BoxShadow::new(`; use `rv_ui_kit::elevation::{elevation_shadows, focus_ring_shadows, composer_shadows_lerp}` (only `crates/rv-ui-kit/src/elevation.rs` constructs shadows)",
                );
            }
        }
        if !in_components {
            for &line in &sites.radios {
                report.error(
                    root,
                    path,
                    line,
                    "raw `Radio::new(`; use `gpui_kit::base::RadioGroup` with `rv_components::SelectableCard`",
                );
            }
            for &(line, ty, guidance) in &sites.raw_upstream_controls {
                report.error(
                    root,
                    path,
                    line,
                    format!("raw upstream `{ty}` outside `rv-components`; {guidance}"),
                );
            }
            for &line in &sites.build_base_calls {
                report.error(
                    root,
                    path,
                    line,
                    "forbidden `.build_base(` outside `rv-components`; use `.build(&theme, cx)`, `MonoToggleChip`, or `InteractiveSurface`",
                );
            }
            for &line in &sites.mono_button_bare {
                report.error(
                    root,
                    path,
                    line,
                    "forbidden `MonoButton::bare(` outside `rv-components`; use `InteractiveSurface`, `StatusBarTrigger`, or `MonoButton::new(..).custom_content()`",
                );
            }
            for (line, root_ty, method) in &sites.kit_style_overrides {
                report.error(
                    root,
                    path,
                    *line,
                    format!("forbidden sizing/typography override `.{method}(..)` directly on `{root_ty}` outside `rv-components`; use `ControlSize::{{Compact, Default, Large}}` or enhance the component primitive"),
                );
            }
            for &(line, root_ty) in &sites.settings_compact_forms {
                report.error(
                    root,
                    path,
                    line,
                    format!("forbidden `ControlSize::Compact` on Settings form control `{root_ty}`; Settings controls must match Sketch's canonical 28px `ControlSize::Default`"),
                );
            }
            for &line in &sites.settings_small_switches {
                report.error(
                    root,
                    path,
                    line,
                    "forbidden `.small()` on `MonoSwitch` in Settings; Settings switches must use the canonical 22px standard size",
                );
            }
            if sites.uses_popover_host {
                for &line in &sites.compact_select_calls {
                    report.error(
                        root,
                        path,
                        line,
                        "nested `compact_select` / `compact_select_end` alongside `AnchoredPopover` / `BlockSettingsPopover`; use `BlockSettingsRow::Segmented` or `BlockSettingsRow::Drill` instead of popup-in-popup dropdowns",
                    );
                }
            }
        }
        for &(line, helper) in &sites.retired_shadows {
            report.error(
                root,
                path,
                line,
                format!("retired shadow helper `{helper}`; use `rv_ui_kit::elevation::elevation_shadows`/`composer_shadows_lerp`"),
            );
        }
        for &(line, method) in &sites.popup_menu_element_px {
            report.error(
                root,
                path,
                line,
                format!(
                    "fixed sizing/typography `.{method}(..)` inside `PopupMenuItem::element(..)`; inherit `PopupMenu`'s rem-based row height (`rems(1.625)`) and `.text_sm()`/`.text_xs()` (or rem padding) so `ElementItem` rows stay aligned with `Item` and `Submenu` rows at any `rem_size`"
                ),
            );
        }
        for &(line, method, context) in &sites.upstream_neg_px_margin {
            report.error(
                root,
                path,
                line,
                format!(
                    "negative non-rem margin `.{method}(..)` inside `{context}` (upstream `gpui-component` row host pads in `rems`); compensate with named `Rems` constants (`const ...: Rems = rems(..)`) instead of `Pixels` / `metrics::SPACE_*`"
                ),
            );
        }
        counts.insert(
            rel,
            (sites.canvas.len(), sites.roles.len(), sites.borders.len()),
        );
    }
    if !saw_retired_components && root.join(RETIRED_KIT_COMPONENTS_DIR).exists() {
        report.error(
            root,
            &root.join(RETIRED_KIT_COMPONENTS_DIR),
            1,
            "retired directory `crates/rv-ui-kit/src/components` must not exist; all styled components belong in `crates/rv-components/src/`",
        );
    }
    let mut tracked = [0, 0];
    for (i, caps) in [CANVAS_EXCEPTION_CAPS, RAW_ROLE_EXCEPTION_CAPS]
        .iter()
        .enumerate()
    {
        for &(name, cap, _) in *caps {
            let Some(&(canvas, roles, _)) = counts.get(Path::new(name)) else {
                continue;
            };
            let actual = if i == 0 { canvas } else { roles };
            if actual < cap {
                let (label, table) = if i == 0 {
                    ("raw `canvas(`", "CANVAS_EXCEPTION_CAPS")
                } else {
                    ("raw generic Role", "RAW_ROLE_EXCEPTION_CAPS")
                };
                report.warnings.push(format!("{name}: {label} count dropped to {actual} (cap={cap}); lower or remove from {table}"));
            } else if actual == cap {
                tracked[i] += 1;
            }
        }
    }
    if tracked != [0, 0] {
        report.warnings.push(format!("{} raw `canvas(` and {} raw generic `Role::*` [DOMAIN_EXCEPTION] site(s) tracked under zero-growth caps (all within cap)", tracked[0], tracked[1]));
    }
    let mut tracked_borders = 0;
    for &(name, cap, _) in RAW_BORDER_EXCEPTION_CAPS {
        let Some(&(_, _, actual)) = counts.get(Path::new(name)) else {
            continue;
        };
        if actual < cap {
            report.warnings.push(format!("{name}: raw `.border*()` count dropped to {actual} (cap={cap}); lower or remove from RAW_BORDER_EXCEPTION_CAPS"));
        } else if actual == cap {
            tracked_borders += 1;
        }
    }
    if tracked_borders > 0 {
        report.warnings.push(format!("{tracked_borders} raw `.border*()` [DOMAIN_EXCEPTION] site(s) tracked under zero-growth caps (all within cap)"));
    }
    super::kit_primitives::check(sources, report);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rules::tests::Fixture;

    fn report_for(fixtures: &[(&str, &str)]) -> Report {
        let (_fixture, sources) = Fixture::ui_sources(fixtures);
        let mut report = Report::default();
        check(&sources, &mut report);
        report
    }

    fn sites(text: &str) -> Sites {
        scan(&Source::parse(text).expect("valid Rust tokens"), false)
    }

    const WRAPPER: &str = r###"use gpui_kit::base::Dialog;
pub const MODAL_SCRIM: u8 = 1;
pub fn build() { ElementPortal::new("m", div().child(canvas(|_,_,_|{},|_,_,_,_|{})).role(Role::Dialog)); let _ = "☑"; }
"###;

    const TEST_FILE: &str = r###"use gpui_kit::base::Dialog;
fn verify() { deferred(); let _ = "☑ ☐"; canvas(|_,_,_|{},|_,_,_,_|{}); div().role(Role::Dialog); }
"###;

    const CLEAN: &str = r###"// Replaced old deferred(anchored()) + MODAL_SCRIM + bounded_popover
fn ok(theme: MonoTheme, modal_param: ModalDialog) {
    let _note = "deferred(anchored())";
    let _a = AnchoredPopover::new("p", theme).open(true).role(Role::Menu);
    let mut _b = ModalDialog::new("m", theme);
    _b = _b.open(true).role(Role::AlertDialog);
    let _c = AnchoredPopover::new("q", theme).when(true, |p| p.role(Role::Menu));
    let _d = MonoMenuRow::new("r", "Row", theme).role(Role::MenuItemCheckBox);
    let _e = modal_param.role(Role::Dialog);
}
#[cfg(test)]
mod tests {
    fn in_cfg_test() { deferred(anchored()); let _ = "☑"; }
}
"###;

    const BANNED: &str = r###"fn bad() {
    let _ = deferred(gpui_kit::anchored());
    let _ = gpui_kit::deferred(anchored());
    let _ = MODAL_SCRIM;
    bounded_popover();
    checkbox_button();
    let _chk = "☑";
    let _uchk = '☐';
    status_tag();
    chat_button();
}
"###;

    const RAW_ROLES: &str = r###"fn bad_roles() {
    canvas(|_,_,_|{},|_,_,_,_|{});
    div().id("x").role(Role::Dialog);
    div().id("y").when(true, |d| d.role(Role::AlertDialog));
    div().role(Role::Alert);
    div().role(Role::ProgressIndicator);
    div().role(Role::Menu);
    div().role(Role::RadioGroup);
    div().role(Role::RadioButton);
    let mut local_div = div();
    local_div = local_div.role(Role::Dialog);
    Node::new(Role::Dialog);
    div().role(Role::Tab);
    div().role(gpui_kit::Role::TabList);
    div().role(Role::ListBox);
    div().role(Role::Switch);
    div().role(Role::CheckBox);
    div().role(Role::Slider);
}
"###;

    /// Roles the navigation/control extension of Rule 5 watches, with their fixture lines.
    const CONTROL_ROLES: [(&str, usize); 6] = [
        ("Tab", 13),
        ("TabList", 14),
        ("ListBox", 15),
        ("Switch", 16),
        ("CheckBox", 17),
        ("Slider", 18),
    ];

    const GROW_CANVAS: &str = r###"fn grow_canvas() {
    canvas(|_,_,_|{},|_,_,_,_|{});
    canvas(|_,_,_|{},|_,_,_,_|{});
}
"###;

    const GROW_ROLE: &str = r###"fn grow_role() {
    div().role(Role::Dialog);
    div().role(Role::Dialog);
}
"###;

    #[test]
    fn deferred_is_restricted_strictly_to_cdk_portal() {
        let report = report_for(&[
            (
                "crates/plugins/demo/src/view.rs",
                "fn view() { deferred(div()); rv_components::ModalDialog::new(\"m\", theme).role(Role::Dialog); }",
            ),
            (
                "crates/rv-components/src/x.rs",
                "fn view() { deferred(div()); }",
            ),
            (
                "crates/rv-components/src/modal_dialog.rs",
                "fn view() { deferred(div()); }",
            ),
            (
                "crates/rv-ui-kit/src/cdk/other.rs",
                "fn view() { deferred(div()); }",
            ),
            (
                "crates/rv-ui-kit/src/cdk/portal.rs",
                "fn view() { deferred(div()); }",
            ),
        ]);
        assert_eq!(report.errors.len(), 4, "{:?}", report.errors);
        for prefix in [
            "crates/plugins/demo/src/view.rs:1: forbidden legacy/raw UI primitive `deferred(`",
            "crates/rv-components/src/x.rs:1: forbidden legacy/raw UI primitive `deferred(`",
            "crates/rv-components/src/modal_dialog.rs:1: forbidden legacy/raw UI primitive `deferred(`",
            "crates/rv-ui-kit/src/cdk/other.rs:1: forbidden legacy/raw UI primitive `deferred(`",
        ] {
            assert!(
                report.errors.iter().any(|e| e.starts_with(prefix)),
                "missing `{prefix}` in {:?}",
                report.errors
            );
        }
    }

    #[test]
    fn original_clean_components_tests_and_layer2_builders() {
        let report = report_for(&[
            ("crates/rv-components/src/modal_dialog.rs", WRAPPER),
            ("crates/rv-ui/src/tests.rs", TEST_FILE),
            ("crates/rv-ui/src/clean_pane.rs", CLEAN),
        ]);
        assert!(report.errors.is_empty(), "{:?}", report.errors);
        for (path, body) in [
            (
                "crates/rv-components/src/lib.rs",
                "use gpui_kit::base::Dialog;\nfn ok() { let _ = \"☑ ☐\"; canvas(|_,_,_|{},|_,_,_,_|{}); div().role(Role::Dialog); }\n",
            ),
            (
                "crates/rv-components/src/nested/wrapper.rs",
                "use gpui_kit::base::Dialog;\nfn ok() { let _ = \"☑ ☐\"; canvas(|_,_,_|{},|_,_,_,_|{}); div().role(Role::Dialog); }\n",
            ),
            ("crates/rv-ui/src/tests.rs", TEST_FILE),
            ("crates/rv-ui/src/parity_tests.rs", TEST_FILE),
            ("crates/rv-ui/src/ui_tree_audit.rs", TEST_FILE),
            ("crates/rv-ui/src/feature_tests.rs", TEST_FILE),
            ("crates/rv-ui/src/test_support.rs", TEST_FILE),
            ("crates/rv-ui/src/tests/fixture.rs", TEST_FILE),
            ("crates/rv-ui/src/test_support/fixture.rs", TEST_FILE),
            ("crates/rv-ui/tests/rendering.rs", TEST_FILE),
            ("crates/rv-ui/examples/playground.rs", TEST_FILE),
        ] {
            assert!(report_for(&[(path, body)]).errors.is_empty(), "{path}");
        }
    }

    #[test]
    fn original_zero_allowlist_mutations_report_exact_lines() {
        let report = report_for(&[("crates/rv-ui/src/bad_overlay.rs", BANNED)]);
        assert_eq!(report.errors.len(), 11, "{:?}", report.errors);
        for (line, pattern) in [
            (2, "deferred("),
            (2, "anchored("),
            (3, "deferred("),
            (3, "anchored("),
            (4, "MODAL_SCRIM"),
            (5, "bounded_popover"),
            (6, "checkbox_button"),
            (7, "'☑'"),
            (8, "'☐'"),
            (9, "status_tag"),
            (10, "chat_button"),
        ] {
            assert!(
                report.errors.iter().any(|error| {
                    error.contains(&format!("bad_overlay.rs:{line}:")) && error.contains(pattern)
                }),
                "{pattern}: {:?}",
                report.errors
            );
        }
    }

    #[test]
    fn original_unallowlisted_canvas_and_every_generic_role() {
        let report = report_for(&[("crates/rv-ui/src/bad_roles.rs", RAW_ROLES)]);
        assert_eq!(report.errors.len(), 2, "{:?}", report.errors);
        assert!(report.errors[0].contains("bad_roles.rs:2: unallowlisted raw `canvas(`"));
        let error = &report.errors[1];
        assert!(error.contains("bad_roles.rs:3: unallowlisted raw generic"));
        for role in WATCHED_GENERIC_ROLES {
            assert!(error.contains(&format!("Role::{role}@")), "{error}");
        }
        for (role, line) in CONTROL_ROLES {
            assert!(
                [",", ")"]
                    .iter()
                    .any(|end| error.contains(&format!("Role::{role}@{line}{end}"))),
                "{role}@{line}: {error}"
            );
        }
        assert!(
            error.contains("Role::Dialog@11") && error.contains("Role::Dialog@12"),
            "{error}"
        );
    }

    #[test]
    fn original_cap_growth_mutations() {
        let report = report_for(&[
            ("crates/plugins/chat/src/composer.rs", GROW_CANVAS),
            ("crates/rv-ui/src/dialogs/image_viewer_window.rs", GROW_ROLE),
        ]);
        assert_eq!(report.errors.len(), 2);
        for path in ["chat/src/composer.rs", "dialogs/image_viewer_window.rs"] {
            assert!(
                report
                    .errors
                    .iter()
                    .any(|error| error.contains(&format!("{path}:3:"))
                        && error.contains("exceeds strict cap 1")
                        && error.contains("[DOMAIN_EXCEPTION]")),
                "{:?}",
                report.errors
            );
        }
    }

    #[test]
    fn caps_pass_at_baseline_and_warn_when_reduced() {
        let baseline = report_for(&[
            ("crates/plugins/chat/src/composer.rs", "canvas();"),
            (
                "crates/plugins/library/src/table/mod.rs",
                "gpui_kit::canvas();",
            ),
            (
                "crates/rv-ui/src/dialogs/image_viewer_window.rs",
                "div().role(gpui_kit::Role::Dialog);",
            ),
        ]);
        assert!(baseline.errors.is_empty());
        assert_eq!(
            baseline.warnings,
            [
                "2 raw `canvas(` and 1 raw generic `Role::*` [DOMAIN_EXCEPTION] site(s) tracked under zero-growth caps (all within cap)",
                "crates/rv-ui/src/dialogs/image_viewer_window.rs: raw `.border*()` count dropped to 0 (cap=2); lower or remove from RAW_BORDER_EXCEPTION_CAPS",
            ]
        );
        for (caps, table, source) in [
            (CANVAS_EXCEPTION_CAPS, "CANVAS_EXCEPTION_CAPS", GROW_CANVAS),
            (
                RAW_ROLE_EXCEPTION_CAPS,
                "RAW_ROLE_EXCEPTION_CAPS",
                GROW_ROLE,
            ),
        ] {
            for &(path, cap, rationale) in caps {
                assert_eq!(cap, 1);
                assert!(rationale.starts_with("[DOMAIN_EXCEPTION]"));
                assert_eq!(report_for(&[(path, source)]).errors.len(), 1);
                let reduced = report_for(&[(path, "")]);
                assert!(reduced.errors.is_empty());
                assert!(
                    reduced
                        .warnings
                        .iter()
                        .any(|warning| warning.contains("count dropped to 0 (cap=1)")
                            && warning.contains(table)),
                    "{path}: {:?}",
                    reduced.warnings
                );
            }
        }
    }

    #[test]
    fn comments_literals_and_methods_are_not_code_bans() {
        let clean = sites(
            r###"
// deferred(anchored()); MODAL_SCRIM; ☑ ☐; canvas(); Role::Menu
/* outer /* ☑ */ ☐ */
/// ☑ ☐ deferred(anchored())
/** ☑ ☐ Role::Menu */
fn f<'a>(s: &'a str) {
    let _ = r##"deferred(anchored()) MODAL_SCRIM bounded_popover checkbox_button status_tag chat_button canvas() Role::Menu"##;
    let _ = b"deferred(anchored())";
    let _ = c"canvas() Role::Menu";
    node.deferred().anchored().canvas();
    node . deferred().anchored().canvas();
    deferred_extra(); Role::MenuItemCheckBox;
}
"###,
        );
        assert!(clean.banned.is_empty());
        assert!(clean.glyphs.is_empty(), "{:?}", clean.glyphs);
        assert!(clean.canvas.is_empty());
        assert!(clean.roles.is_empty());
        let imports = sites(
            "use old::{MODAL_SCRIM, bounded_popover, checkbox_button, status_tag, chat_button};",
        );
        assert_eq!(imports.banned.len(), 5);
    }

    #[test]
    fn glyph_literals_keep_multiline_source_locations() {
        let found = sites(
            "let s = r###\"☑\n☐\"###;\nlet c = '☑';\nlet s = c\"☐\";\n#[doc = \"☑\"] fn f() {}",
        );
        assert_eq!(
            found.glyphs,
            [(1, '☑'), (2, '☐'), (3, '☑'), (4, '☐'), (5, '☑')]
        );
        assert!(sites(r#"let escaped = "\u{2611}";"#).glyphs.is_empty());
    }

    #[test]
    fn cfg_test_items_fields_and_statements_keep_production_neighbors() {
        let found = sites(
            r#"#[cfg(test)] fn test() { deferred(); }
fn live() {
    #[cfg(test)] let test = "☑";
    #[cfg(test)] { canvas(); }
    #[cfg(test)] if a { div().role(Role::Menu); } else { anchored(); }
    #[cfg(test)] crate::fixture! { MODAL_SCRIM }
    deferred();
}
struct Fields { #[cfg(test)] field: checkbox_button, live: u8 }
#[cfg(test)] mod tests; fn neighbor() { canvas(); }
#[cfg(not(test))] fn normal() { div().role(Role::Menu); }
"#,
        );
        assert!(found.banned.is_empty());
        assert_eq!(found.deferred, [7]);
        assert!(found.glyphs.is_empty());
        assert_eq!(found.canvas, [10]);
        assert_eq!(found.roles, [(11, "Menu".to_owned())]);
    }

    #[test]
    fn layer2_paths_bindings_parameters_and_conditionals_are_resolved() {
        for host in LAYER2_ROLE_HOSTS {
            for prefix in [
                "",
                "crate::",
                "super::",
                "modal::",
                "rv_components::modal::",
                "rv_components::",
            ] {
                let code = format!("{prefix}{host}::new().role(Role::Dialog)");
                assert!(sites(&code).roles.is_empty(), "{code}");
            }
        }
        for code in [
            "fn f(mut p: &crate::modal::ModalDialog) { p.role(Role::Dialog); }",
            "fn f(p: &rv_components::ModalDialog) { p.role(Role::Dialog); }",
            "fn f<'a>(p: &'a mut ModalDialog<'a>) { p.open(true).role(Role::Dialog); }",
            "let p: ModalDialog = build(); p.role(Role::Dialog);",
            "let p: ModalDialog; p = build(); p.role(Role::Dialog);",
            "let p = ModalDialog::new(); let alias = p; alias.role(Role::Dialog);",
            "AnchoredPopover::new().when(true, |p| p.open(true).role(Role::Menu))",
            "AnchoredPopover::new().when(true, move |mut p| { p.role(Role::Menu) })",
            "AnchoredPopover::new().when_some(value, |p, value| p.role(Role::Menu))",
            "AnchoredPopover::new().when(true, |p| p.when_some(value, |p, v| p.role(Role::Menu)))",
            "let f = |p: ModalDialog| p.role(Role::Dialog);",
        ] {
            assert!(
                sites(code).roles.is_empty(),
                "{code}: {:?}",
                sites(code).roles
            );
        }
    }

    #[test]
    fn unknown_nested_shadowed_and_unrelated_hosts_fail_closed() {
        for code in [
            "unknown.role(Role::Menu)",
            "Node::new(Role::Dialog)",
            "ModalDialog::new().child(div().role(Role::Menu))",
            "ModalDialog::new().role(wrap(Role::Dialog))",
            "ModalDialog::new().role({ Role::Dialog })",
            "ModalDialog::new().when(true, |p| div().role(Role::Menu))",
            "ModalDialog::new().when_some(value, |p, v| v.role(Role::Menu))",
            "div().when(true, |p| p.role(Role::Menu))",
            "let p = ModalDialog::new(); let p = div(); p.role(Role::Menu);",
            "let p = ModalDialog::new(); p = div(); p.role(Role::Menu);",
            "let p = ModalDialog::new(); { let p = div(); p.role(Role::Menu); } p.role(Role::Dialog);",
            "let p = ModalDialog::new(); f(|p| p.role(Role::Menu));",
            "let p = ModalDialog::new(); fn f(p: Div) { p.role(Role::Menu); }",
            "let p: Option<ModalDialog> = None; p.role(Role::Menu);",
            "let p = ModalDialog::new(); p.child.role(Role::Menu);",
            "ModalDialog::new().when(true, |p| p.role(Role::Menu)); p.role(Role::Menu);",
        ] {
            assert_eq!(sites(code).roles.len(), 1, "{code}");
        }
    }

    #[test]
    fn navigation_and_control_roles_pass_only_through_layer2_hosts() {
        for (role, _) in CONTROL_ROLES {
            let raw = format!("fn f() {{ div().role(Role::{role}); }}");
            assert_eq!(sites(&raw).roles.len(), 1, "{raw}");
            let hosted = format!(
                "fn f() {{ AnchoredPopover::new(\"p\", theme).role(Role::{role}); MonoMenuRow::new(\"r\", \"Row\", theme).role(Role::{role}); }}"
            );
            assert!(sites(&hosted).roles.is_empty(), "{hosted}");
        }
        // Similar names are not the watched roles.
        assert!(
            sites("fn f() { div().role(Role::TabPanel); row.role(Role::ListBoxOption); div().role(Role::MenuItemCheckBox); }")
                .roles
                .is_empty()
        );
        let report = report_for(&[(
            "crates/rv-ui/src/settings/sidebar.rs",
            "fn f() { div().role(Role::Tab); }",
        )]);
        assert_eq!(report.errors.len(), 1, "{:?}", report.errors);
        assert!(report.errors[0].contains("sidebar.rs:1: unallowlisted raw generic `Role::Tab`"));
        assert!(report.errors[0].contains("NavTabs"));
    }

    #[test]
    fn retired_button_helpers_and_scrims_are_rejected_outside_their_owners() {
        let report = report_for(&[(
            "crates/rv-ui/src/library/rows.rs",
            "use rv_ui_kit::components::mono_button;\nfn f() {\n    mono_icon_button(\"x\");\n    let s = theme.scrim;\n    div().bg(theme.scrim_overlay);\n    modal_scrim(&theme);\n    confirm_danger_action(a, b);\n}\n",
        )]);
        let errors = &report.errors;
        assert_eq!(errors.len(), 6, "{errors:?}");
        for (line, needle) in [
            (1, "retired button helper `mono_button`"),
            (3, "retired button helper `mono_icon_button`"),
            (4, "scrim colour `scrim`"),
            (5, "scrim colour `scrim_overlay`"),
            (6, "forbidden legacy/raw UI primitive `modal_scrim(`"),
            (
                7,
                "forbidden legacy/raw UI primitive `confirm_danger_action(`",
            ),
        ] {
            assert!(
                errors
                    .iter()
                    .any(|error| error.contains(&format!("rows.rs:{line}:"))
                        && error.contains(needle)),
                "{needle}: {errors:?}"
            );
        }
        // The theme defines the scrim tokens; components own the overlays.
        assert!(
            report_for(&[(
                "crates/rv-ui-kit/src/theme.rs",
                "fn map(mono: &MonoTheme) { colors.overlay = mono.scrim; }"
            )])
            .errors
            .is_empty()
        );
        assert!(
            report_for(&[(
                "crates/rv-components/src/modal_dialog.rs",
                "pub fn modal_scrim(theme: &MonoTheme) -> Hsla { theme.scrim }\npub fn mono_button() {}"
            )])
            .errors
            .is_empty()
        );
        // Strings, comments and look-alike names are not uses.
        assert!(
            report_for(&[(
                "crates/rv-ui/src/ui_tree_audit.rs",
                "// theme.scrim mono_button()\nconst IDS: &[&str] = &[\"settings-dialog-scrim\", \"mono_button\"];\nfn scrimmed() { let scrim = theme.viewer_surface; div().bg(scrim); MonoButton::new(\"a\", \"b\"); layer.scrim(); }"
            )])
            .errors
            .is_empty()
        );
    }

    const WORKSPACE_PRIMITIVES: &str = r###"fn bad(theme: MonoTheme) {
    let _shadow = gpui_kit::BoxShadow::new(px(0.), px(8.), theme.shadow_contact);
    let _radio = gpui_kit::base::Radio::new("a");
    let _c = mono_composer_shadow();
    let _p = mono_popover_shadow();
    let _m = mono_modal_shadow();
    div().border_1();
}
"###;

    #[test]
    fn shadows_radios_retired_helpers_and_borders_are_rejected_by_home() {
        let report = report_for(&[("crates/plugins/demo/src/view.rs", WORKSPACE_PRIMITIVES)]);
        assert_eq!(report.errors.len(), 6, "{:?}", report.errors);
        for (line, needle) in [
            (2, "raw `BoxShadow::new(`"),
            (3, "raw `Radio::new(`"),
            (4, "retired shadow helper `mono_composer_shadow`"),
            (5, "retired shadow helper `mono_popover_shadow`"),
            (6, "retired shadow helper `mono_modal_shadow`"),
            (7, "unallowlisted raw `.border*()`"),
        ] {
            assert!(
                report
                    .errors
                    .iter()
                    .any(|error| error.contains(&format!("view.rs:{line}:"))
                        && error.contains(needle)),
                "{needle}: {:?}",
                report.errors
            );
        }
    }

    #[test]
    fn workspace_bans_keep_only_elevation_and_component_homes() {
        // `elevation.rs` is the sole shadow constructor.
        assert!(
            report_for(&[(
                "crates/rv-ui-kit/src/elevation.rs",
                "fn f(theme: MonoTheme) { BoxShadow::new(px(0.), px(8.), theme.shadow_contact); }"
            )])
            .errors
            .is_empty()
        );
        // `SelectableCard` owns the only `Radio::new`, and components own their borders.
        assert!(
            report_for(&[(
                "crates/rv-components/src/selectable_card.rs",
                "fn f(id: &'static str) { let _ = Radio::new(id); div().border_1(); }"
            )])
            .errors
            .is_empty()
        );
        // `anchored(` is now workspace-wide, the component layer included.
        let report = report_for(&[(
            "crates/rv-components/src/custom.rs",
            "fn f() { anchored(); let _ = mono_modal_shadow(); }",
        )]);
        assert_eq!(report.errors.len(), 2, "{:?}", report.errors);
        for needle in ["`anchored(`", "retired shadow helper `mono_modal_shadow`"] {
            assert!(
                report.errors.iter().any(|error| error.contains(needle)),
                "{needle}: {:?}",
                report.errors
            );
        }
    }

    #[test]
    fn raw_borders_hold_at_their_caps_and_reject_new_sites() {
        let at_cap = "fn f() { div().border_1(); div().border_1(); }";
        assert!(
            report_for(&[("crates/rv-ui/src/dialogs/image_viewer_window.rs", at_cap)])
                .errors
                .is_empty()
        );
        let over = format!("{at_cap} div().border_1();");
        let report = report_for(&[("crates/rv-ui/src/dialogs/image_viewer_window.rs", &over)]);
        assert_eq!(report.errors.len(), 1, "{:?}", report.errors);
        assert!(report.errors[0].contains("raw `.border*()` count 3 exceeds strict cap 2"));
        assert!(report.errors[0].contains("[DOMAIN_EXCEPTION]"));
        let report = report_for(&[(
            "crates/rv-ui/src/library/rows.rs",
            "fn f() { div().border_1(); div().border_b(px(1.)); div().border_t(px(1.)); }",
        )]);
        assert_eq!(report.errors.len(), 1, "{:?}", report.errors);
        assert!(report.errors[0].contains("unallowlisted raw `.border*()` (count=3)"));
        assert!(report.errors[0].contains("SurfaceCard"));
        let retired = report_for(&[(
            "crates/plugins/demo/src/view.rs",
            "fn f() { settings_entity_row(); analyzer_overflow_button(); }",
        )]);
        assert_eq!(retired.errors.len(), 2, "{:?}", retired.errors);
        // `#[cfg(test)]` code never counts against the cap.
        assert!(
            report_for(&[(
                "crates/rv-ui/src/library/rows.rs",
                "#[cfg(test)] fn f() { div().border_1(); }"
            )])
            .errors
            .is_empty()
        );
        // Raw upstream interactive controls are rejected outside `rv-components/src/`,
        // while `std::process::Command::new` remains allowed.
        let report = report_for(&[(
            "crates/rv-ui/src/layout/sample.rs",
            "fn f() { let _ = Command::new(&s); let _ = CommandItem::new(); let _ = Checkbox::new(\"a\"); let _ = Switch::new(\"b\"); let _ = Progress::new(\"c\"); let _ = Select::new(&s); let _ = PopupMenuItem::new(\"x\"); let _ = std::process::Command::new(\"ls\"); }",
        )]);
        assert_eq!(report.errors.len(), 7, "{:?}", report.errors);
        for needle in [
            "MonoCommand",
            "MonoCommandItem",
            "MonoCheckbox",
            "MonoSwitch",
            "MonoProgress",
            "MonoSelect",
            "MonoPopupMenuItem",
        ] {
            assert!(
                report.errors.iter().any(|error| error.contains(needle)),
                "{needle}: {:?}",
                report.errors
            );
        }
    }

    #[test]
    fn popup_menu_element_rejects_fixed_height_padding_and_text_size_even_in_components() {
        let bad = r#"
const PAD_PX: Pixels = px(2.);
fn build() {
    let _ = PopupMenuItem::element(move |_, _| {
        div()
            .min_h(metrics::CONTROL_H_MD)
            .h(metrics::CONTROL_H_XS)
            .py(metrics::SPACE_2)
            .pt(px(2.))
            .pb(PAD_PX)
            .text_size(metrics::FONT_SIZE_SM)
            .mx(-metrics::SPACE_4)
    });
}
"#;
        let report = report_for(&[("crates/rv-components/src/menu_row.rs", bad)]);
        assert_eq!(report.errors.len(), 7, "{:?}", report.errors);
        for (line, needle) in [
            (6, "`.min_h(..)`"),
            (7, "`.h(..)`"),
            (8, "`.py(..)`"),
            (9, "`.pt(..)`"),
            (10, "`.pb(..)`"),
            (11, "`.text_size(..)`"),
            (
                12,
                "negative non-rem margin `.mx(..)` inside `PopupMenuItem::element(..)`",
            ),
        ] {
            assert!(
                report.errors.iter().any(|error| {
                    error.contains(&format!("menu_row.rs:{line}:")) && error.contains(needle)
                }),
                "{needle}: {:?}",
                report.errors
            );
        }

        let clean = r#"
const ROW_PAD_Y: gpui_kit::Rems = gpui_kit::rems(0.125);
fn build() {
    let _ = PopupMenuItem::element(move |_, _| {
        div()
            .py_0p5()
            .py(ROW_PAD_Y)
            .mx(-ROW_PAD_Y)
            .text_xs()
            .child(div().text_sm())
    });
}
#[cfg(test)]
fn test_only() {
    let _ = PopupMenuItem::element(|_, _| div().min_h(metrics::CONTROL_H_MD));
}
"#;
        let clean_report = report_for(&[("crates/rv-components/src/menu_row.rs", clean)]);
        assert!(clean_report.errors.is_empty(), "{:?}", clean_report.errors);

        let forbidden_gpui_component = r#"
use gpui_kit::component::menu::PopupMenu;
use gpui_component::Icon;
"#;
        let banned_report = report_for(&[(
            "crates/rv-components/src/menu_row.rs",
            forbidden_gpui_component,
        )]);
        assert_eq!(banned_report.errors.len(), 2, "{:?}", banned_report.errors);
        assert!(banned_report.errors[0].contains("forbidden `gpui-component`"));
    }

    #[test]
    fn upstream_rem_row_hosts_reject_negative_pixel_margins_and_allow_rems() {
        let bad_cmd = r#"
const PAD_PX: Pixels = metrics::SPACE_8;
fn build() {
    let _ = CommandItem::new().child(|_, _| {
        div()
            .mx(-metrics::SPACE_8)
            .my(-px(6.))
            .mt(px(-4.))
    });
    let item = CommandItem::new();
    let _ = item.child(|_, _| div().ml(-PAD_PX));
}
"#;
        let report = report_for(&[("crates/rv-components/src/command.rs", bad_cmd)]);
        assert_eq!(report.errors.len(), 4, "{:?}", report.errors);
        for (line, needle) in [
            (6, "`.mx(..)` inside `CommandItem::new(..)`"),
            (7, "`.my(..)` inside `CommandItem::new(..)`"),
            (8, "`.mt(..)` inside `CommandItem::new(..)`"),
            (11, "`.ml(..)` inside `CommandItem::new(..)`"),
        ] {
            assert!(
                report.errors.iter().any(|error| {
                    error.contains(&format!("command.rs:{line}:")) && error.contains(needle)
                }),
                "{needle}: {:?}",
                report.errors
            );
        }

        let bad_select = r#"
impl<V: Clone> SelectItem for MonoSelectItem<V> {
    fn render(&self) {
        div()
            .my(-metrics::SPACE_4)
            .mb(gpui_kit::px(-2.));
    }
}
"#;
        let report = report_for(&[("crates/rv-components/src/select.rs", bad_select)]);
        assert_eq!(report.errors.len(), 2, "{:?}", report.errors);
        assert!(
            report.errors[0].contains("select.rs:5:")
                && report.errors[0].contains("`.my(..)` inside `impl SelectItem`"),
            "{:?}",
            report.errors
        );
        assert!(
            report.errors[1].contains("select.rs:6:")
                && report.errors[1].contains("`.mb(..)` inside `impl SelectItem`"),
            "{:?}",
            report.errors
        );

        let bad_mono_cmd = r#"
fn build() {
    let _ = MonoCommandItem::new("a", "A").child(|_, _| div().mx(-metrics::SPACE_8));
}
"#;
        let report = report_for(&[("crates/rv-ui/src/layout/command_center.rs", bad_mono_cmd)]);
        assert_eq!(report.errors.len(), 1, "{:?}", report.errors);
        assert!(report.errors[0].contains("`.mx(..)` inside `MonoCommandItem::new(..)`"));

        let clean = r#"
const ITEM_ROW_PAD_X: Rems = rems(0.5);
const ITEM_ROW_PAD_Y: Rems = rems(0.375);
const SELECT_ITEM_PAD_Y: Rems = rems(0.25);
fn build() {
    let _ = CommandItem::new().child(|_, _| {
        div()
            .mx(-ITEM_ROW_PAD_X)
            .my(-ITEM_ROW_PAD_Y)
            .px(ITEM_ROW_PAD_X)
            .py(ITEM_ROW_PAD_Y)
    });
    let _ = MonoCommandItem::new("a", "A").child(|_, _| {
        div().text_size(metrics::FONT_SIZE_MD).px(metrics::SPACE_4)
    });
    // Unrelated local pixel offset outside upstream rem-padded row hosts stays allowed.
    let _ = div().mt(-metrics::SPACE_6);
}
impl<V: Clone> SelectItem for MonoSelectItem<V> {
    fn render(&self) {
        div().my(-SELECT_ITEM_PAD_Y).py(SELECT_ITEM_PAD_Y);
    }
}
impl<D: SelectDelegate> MonoSelect<D>
where
    <D::Item as SelectItem>::Value: Clone,
{
    fn render(&self) {
        div().mt(-metrics::SPACE_4);
    }
}
"#;
        let clean_report = report_for(&[("crates/rv-components/src/select.rs", clean)]);
        assert!(clean_report.errors.is_empty(), "{:?}", clean_report.errors);
    }

    #[test]
    fn business_crates_cannot_bypass_components_via_forbidden_cdk_modules() {
        let bad = r#"
use rv_ui_kit::cdk::overlay::OverlayLayer;
use rv_ui_kit::cdk::{a11y::Announce, dialog::CdkDialog, menu::MenuStack};
use rv_ui_kit::cdk::*;
use rv_ui_kit::cdk;
use rv_ui_kit::{theme::MonoTheme, cdk::{bidi, portal::ElementPortal}};
fn render() {
    let _ = rv_ui_kit::cdk::portal::ElementPortal::new();
    let _ = rv_ui_kit::cdk::a11y::live_region();
}
"#;
        for path in [
            "crates/rv-ui/src/layout/bypass.rs",
            "crates/rv-plugin-api/src/bypass.rs",
            "crates/plugins/demo/src/bypass.rs",
        ] {
            let report = report_for(&[(path, bad)]);
            assert_eq!(report.errors.len(), 7, "{path}: {:?}", report.errors);
        }

        // Non-bypassing CDK helpers (a11y, bidi, etc.) stay allowed in business crates.
        let allowed_business = r#"
use rv_ui_kit::cdk::a11y::live_region;
use rv_ui_kit::cdk::{bidi::dir, scrolling};
use rv_ui_kit::{theme::MonoTheme, cdk::table::TableColumn};
"#;
        assert!(
            report_for(&[("crates/rv-ui/src/layout/ok.rs", allowed_business)])
                .errors
                .is_empty()
        );

        // `rv-components` itself IS allowed to build directly on `cdk::{overlay, dialog, menu, portal}`,
        // and headless `Role::{ListBox, Menu, TabList, Tab}` stay allowed inside `cdk/`.
        assert!(
            report_for(&[
                ("crates/rv-components/src/modal_dialog.rs", bad),
                (
                    "crates/rv-ui-kit/src/cdk/listbox.rs",
                    "fn f() { div().role(Role::ListBox).role(Role::TabList); }"
                ),
            ])
            .errors
            .is_empty()
        );

        // Retired `crates/rv-ui-kit/src/components/` directory fails closed if reintroduced.
        let retired = report_for(&[("crates/rv-ui-kit/src/components/rogue.rs", "pub fn f() {}")]);
        assert_eq!(retired.errors.len(), 1, "{:?}", retired.errors);
        assert!(retired.errors[0].contains("retired `crates/rv-ui-kit/src/components/`"));
    }

    #[test]
    fn rejects_retired_analyzer_config_popover_and_nested_compact_select_in_popovers() {
        let bad = r#"
fn render() {
    let _ = analyzer_config_popover("id");
    let _ = BlockSettingsPopover::new("p", "t", "l", "T", theme);
    let _ = compact_select_end(trigger, options, theme, |_, _| {});
}
"#;
        let report = report_for(&[("crates/plugins/demo/src/view.rs", bad)]);
        assert!(
            report
                .errors
                .iter()
                .any(|e| e.contains("analyzer_config_popover")),
            "{:?}",
            report.errors
        );
        assert!(
            report
                .errors
                .iter()
                .any(|e| e.contains("nested `compact_select`")),
            "{:?}",
            report.errors
        );

        let form_only = r#"
fn render() {
    let _ = compact_select_end(trigger, options, theme, |_, _| {});
}
"#;
        let clean = report_for(&[("crates/plugins/demo/src/settings_page.rs", form_only)]);
        assert!(clean.errors.is_empty(), "{:?}", clean.errors);
    }

    #[test]
    fn missing_ui_directory_and_tokenization_errors_fail_closed() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"));
        let sources = Sources::read(root, &Default::default());
        let mut report = Report::default();
        check(&sources, &mut report);
        assert_eq!(report.errors, ["crates/rv-ui/src:1: missing directory"]);
        let root = root.parent().expect("workspace root");
        let sources = Sources {
            root: root.to_owned(),
            files: Err("crates/rv-ui-kit/src/probe.rs:2: cannot tokenize Rust".to_owned()),
        };
        let mut report = Report::default();
        check(&sources, &mut report);
        assert_eq!(
            report.errors,
            ["crates/rv-ui-kit/src/probe.rs:2: cannot tokenize Rust"]
        );
    }

    #[test]
    fn enforces_kit_escape_hatch_locks_and_settings_size_uniformity() {
        let bad_external = r#"
fn render(theme: MonoTheme, cx: &App) {
    let _ = gpui_kit::base::Button::new("raw-btn");
    let _ = MonoButton::new("a", "A").size(MonoButtonSize::Md).build_base(&theme);
    let _ = MonoButton::bare("b").h(px(20.));
    let _ = MonoInput::new(&st, theme).size(MonoInputSize::Lg).text_size(metrics::FONT_SIZE_XS);
    let _ = MonoTextarea::new(&ta, theme).height(px(96.)).h(px(96.));
}
"#;
        let report = report_for(&[("crates/rv-ui/src/layout/demo.rs", bad_external)]);
        for needle in [
            "raw upstream `Button`",
            "MonoButtonSize",
            "`.build_base(`",
            "`MonoButton::bare(`",
            "`.h(..)` directly on `MonoButton`",
            "MonoInputSize",
            "`.text_size(..)` directly on `MonoInput`",
        ] {
            assert!(
                report.errors.iter().any(|e| e.contains(needle)),
                "missing expected error for `{needle}`: {:?}",
                report.errors
            );
        }
        assert!(
            !report.errors.iter().any(|e| e.contains("MonoTextarea")),
            "MonoTextarea must be exempt from kit_style_overrides: {:?}",
            report.errors
        );

        let bad_settings = r#"
fn render_settings(theme: MonoTheme, cx: &App) {
    let _ = MonoInput::new(&s, theme).size(ControlSize::Compact);
    let _ = MonoSelect::new(&sel, theme).size(ControlSize::Compact);
    let _ = MonoDropdownSelect::new("d", "D", opts, theme).size(ControlSize::Compact);
    let _ = MonoSegmentedTabs::new("t", theme).size(ControlSize::Compact);
    let _ = MonoNumberInput::new(&n, theme).size(ControlSize::Compact);
    let _ = MonoSwitch::new("sw", theme).small();
    // Row icon button + textarea remain allowed:
    let _ = MonoButton::icon_only("row-del", IconName::Trash, "Delete").size(ControlSize::Compact).build(&theme, cx);
}
"#;
        let settings_report = report_for(&[("crates/rv-ui/src/settings/demo.rs", bad_settings)]);
        assert_eq!(
            settings_report.errors.len(),
            6,
            "{:?}",
            settings_report.errors
        );
        let plugin_settings_report =
            report_for(&[("crates/plugins/demo/src/settings_page.rs", bad_settings)]);
        assert_eq!(
            plugin_settings_report.errors.len(),
            6,
            "{:?}",
            plugin_settings_report.errors
        );
    }
}
