//! Crisp geometric 16×16 stroke SVG icons and authentic full-color brand icons
//! rendered natively via `rune::Icon`.

use rune::Icon;
use toktally_core::model::AgentKind;

/// Official Claude sunburst brand icon (`@lobehub/icons-static-svg` claude-color).
pub static AGENT_CLAUDE: Icon = Icon::svg(
    "tt-agent-claude",
    r##"<svg viewBox="0 0 24 24" xmlns="http://www.w3.org/2000/svg"><path d="M4.709 15.955l4.72-2.647.08-.23-.08-.128H9.2l-.79-.048-2.698-.073-2.339-.097-2.266-.122-.571-.121L0 11.784l.055-.352.48-.321.686.06 1.52.103 2.278.158 1.652.097 2.449.255h.389l.055-.157-.134-.098-.103-.097-2.358-1.596-2.552-1.688-1.336-.972-.724-.491-.364-.462-.158-1.008.656-.722.881.06.225.061.893.686 1.908 1.476 2.491 1.833.365.304.145-.103.019-.073-.164-.274-1.355-2.446-1.446-2.49-.644-1.032-.17-.619a2.97 2.97 0 01-.104-.729L6.283.134 6.696 0l.996.134.42.364.62 1.414 1.002 2.229 1.555 3.03.456.898.243.832.091.255h.158V9.01l.128-1.706.237-2.095.23-2.695.08-.76.376-.91.747-.492.584.28.48.685-.067.444-.286 1.851-.559 2.903-.364 1.942h.212l.243-.242.985-1.306 1.652-2.064.73-.82.85-.904.547-.431h1.033l.76 1.129-.34 1.166-1.064 1.347-.881 1.142-1.264 1.7-.79 1.36.073.11.188-.02 2.856-.606 1.543-.28 1.841-.315.833.388.091.395-.328.807-1.969.486-2.309.462-3.439.813-.042.03.049.061 1.549.146.662.036h1.622l3.02.225.79.522.474.638-.079.485-1.215.62-1.64-.389-3.829-.91-1.312-.329h-.182v.11l1.093 1.068 2.006 1.81 2.509 2.33.127.578-.322.455-.34-.049-2.205-1.657-.851-.747-1.926-1.62h-.128v.17l.444.649 2.345 3.521.122 1.08-.17.353-.608.213-.668-.122-1.374-1.925-1.415-2.167-1.143-1.943-.14.08-.674 7.254-.316.37-.729.28-.607-.461-.322-.747.322-1.476.389-1.924.315-1.53.286-1.9.17-.632-.012-.042-.14.018-1.434 1.967-2.18 2.945-1.726 1.845-.414.164-.717-.37.067-.662.401-.589 2.388-3.036 1.44-1.882.93-1.086-.006-.158h-.055L4.132 18.56l-1.13.146-.487-.456.061-.746.231-.243 1.908-1.312-.006.006z" fill="#D97757" fill-rule="nonzero"/></svg>"##,
);

/// Official OpenAI Codex 6-petal blossom mark (`@lobehub/icons-static-svg` openai).
/// Uses `currentColor` so it renders crisp white on dark surfaces and charcoal on light surfaces.
pub static AGENT_CODEX: Icon = Icon {
    name: "tt-agent-codex",
    view: 24.0,
    body: r#"<path fill="currentColor" fill-rule="evenodd" d="M9.205 8.658v-2.26c0-.19.072-.333.238-.428l4.543-2.616c.619-.357 1.356-.523 2.117-.523 2.854 0 4.662 2.212 4.662 4.566 0 .167 0 .357-.024.547l-4.71-2.759a.797.797 0 00-.856 0l-5.97 3.473zm10.609 8.8V12.06c0-.333-.143-.57-.429-.737l-5.97-3.473 1.95-1.118a.433.433 0 01.476 0l4.543 2.617c1.309.76 2.189 2.378 2.189 3.948 0 1.808-1.07 3.473-2.76 4.163zM7.802 12.703l-1.95-1.142c-.167-.095-.239-.238-.239-.428V5.899c0-2.545 1.95-4.472 4.591-4.472 1 0 1.927.333 2.712.928L8.23 5.067c-.285.166-.428.404-.428.737v6.898zM12 15.128l-2.795-1.57v-3.33L12 8.658l2.795 1.57v3.33L12 15.128zm1.796 7.23c-1 0-1.927-.332-2.712-.927l4.686-2.712c.285-.166.428-.404.428-.737v-6.898l1.974 1.142c.167.095.238.238.238.428v5.233c0 2.545-1.974 4.472-4.614 4.472zm-5.637-5.303l-4.544-2.617c-1.308-.761-2.188-2.378-2.188-3.948A4.482 4.482 0 014.21 6.327v5.423c0 .333.143.571.428.738l5.947 3.449-1.95 1.118a.432.432 0 01-.476 0zm-.262 3.9c-2.688 0-4.662-2.021-4.662-4.519 0-.19.024-.38.047-.57l4.686 2.71c.286.167.571.167.856 0l5.97-3.448v2.26c0 .19-.07.333-.237.428l-4.543 2.616c-.619.357-1.356.523-2.117.523zm5.899 2.83a5.947 5.947 0 005.827-4.756C22.287 18.339 24 15.84 24 13.296c0-1.665-.713-3.282-1.998-4.448.119-.5.19-.999.19-1.498 0-3.401-2.759-5.947-5.946-5.947-.642 0-1.26.095-1.88.31A5.962 5.962 0 0010.205 0a5.947 5.947 0 00-5.827 4.757C1.713 5.447 0 7.945 0 10.49c0 1.666.713 3.283 1.998 4.448-.119.5-.19 1-.19 1.499 0 3.401 2.759 5.946 5.946 5.946.642 0 1.26-.095 1.88-.309a5.96 5.96 0 004.162 1.713z"/>"#,
};

/// Official Google Antigravity 4-color brand icon (`@lobehub/icons-static-svg` antigravity-color).
pub static AGENT_AGY: Icon = Icon::svg(
    "tt-agent-agy",
    r##"<svg viewBox="0 0 24 24" xmlns="http://www.w3.org/2000/svg"><mask height="23" id="tt-agy-m" maskUnits="userSpaceOnUse" width="24" x="0" y="1"><path d="M21.751 22.607c1.34 1.005 3.35.335 1.508-1.508C17.73 15.74 18.904 1 12.037 1 5.17 1 6.342 15.74.815 21.1c-2.01 2.009.167 2.511 1.507 1.506 5.192-3.517 4.857-9.714 9.715-9.714 4.857 0 4.522 6.197 9.714 9.715z" fill="#fff"/></mask><g mask="url(#tt-agy-m)"><g filter="url(#tt-agy-f1)"><path d="M-1.018-3.992c-.408 3.591 2.686 6.89 6.91 7.37 4.225.48 7.98-2.043 8.387-5.633.408-3.59-2.686-6.89-6.91-7.37-4.225-.479-7.98 2.043-8.387 5.633z" fill="#FFE432"/></g><g filter="url(#tt-agy-f2)"><path d="M15.269 7.747c1.058 4.557 5.691 7.374 10.348 6.293 4.657-1.082 7.575-5.653 6.516-10.21-1.058-4.556-5.691-7.374-10.348-6.292-4.657 1.082-7.575 5.653-6.516 10.21z" fill="#FC413D"/></g><g filter="url(#tt-agy-f3)"><path d="M-12.443 10.804c1.338 4.703 7.36 7.11 13.453 5.378 6.092-1.733 9.947-6.95 8.61-11.652C8.282-.173 2.26-2.58-3.833-.848-9.925.884-13.78 6.1-12.443 10.804z" fill="#00B95C"/></g><g filter="url(#tt-agy-f4)"><path d="M-12.443 10.804c1.338 4.703 7.36 7.11 13.453 5.378 6.092-1.733 9.947-6.95 8.61-11.652C8.282-.173 2.26-2.58-3.833-.848-9.925.884-13.78 6.1-12.443 10.804z" fill="#00B95C"/></g><g filter="url(#tt-agy-f5)"><path d="M-7.608 14.703c3.352 3.424 9.126 3.208 12.896-.483 3.77-3.69 4.108-9.459.756-12.883C2.69-2.087-3.083-1.871-6.853 1.82c-3.77 3.69-4.108 9.458-.755 12.883z" fill="#00B95C"/></g><g filter="url(#tt-agy-f6)"><path d="M9.932 27.617c1.04 4.482 5.384 7.303 9.7 6.3 4.316-1.002 6.971-5.448 5.93-9.93-1.04-4.483-5.384-7.304-9.7-6.301-4.316 1.002-6.971 5.448-5.93 9.93z" fill="#3186FF"/></g><g filter="url(#tt-agy-f7)"><path d="M2.572-8.185C.392-3.329 2.778 2.472 7.9 4.771c5.122 2.3 11.042.227 13.222-4.63 2.18-4.855-.205-10.656-5.327-12.955-5.122-2.3-11.042-.227-13.222 4.63z" fill="#FBBC04"/></g><g filter="url(#tt-agy-f8)"><path d="M-3.267 38.686c-5.277-2.072 3.742-19.117 5.984-24.83 2.243-5.712 8.34-8.664 13.616-6.592 5.278 2.071 11.533 13.482 9.29 19.195-2.242 5.713-23.613 14.298-28.89 12.227z" fill="#3186FF"/></g><g filter="url(#tt-agy-f9)"><path d="M28.71 17.471c-1.413 1.649-5.1.808-8.236-1.878-3.135-2.687-4.531-6.201-3.118-7.85 1.412-1.649 5.1-.808 8.235 1.878s4.532 6.2 3.119 7.85z" fill="#749BFF"/></g><g filter="url(#tt-agy-f10)"><path d="M18.163 9.077c5.81 3.93 12.502 4.19 14.946.577 2.443-3.612-.287-9.727-6.098-13.658-5.81-3.931-12.502-4.19-14.946-.577-2.443 3.612.287 9.727 6.098 13.658z" fill="#FC413D"/></g><g filter="url(#tt-agy-f11)"><path d="M-.915 2.684c-1.44 3.473-.97 6.967 1.05 7.804 2.02.837 4.824-1.3 6.264-4.772 1.44-3.473.97-6.967-1.05-7.804-2.02-.837-4.824 1.3-6.264 4.772z" fill="#FFEE48"/></g></g><defs><filter color-interpolation-filters="sRGB" filterUnits="userSpaceOnUse" height="17.587" id="tt-agy-f1" width="19.838" x="-3.288" y="-11.917"><feFlood flood-opacity="0" result="BackgroundImageFix"/><feBlend in="SourceGraphic" in2="BackgroundImageFix" result="shape"/><feGaussianBlur stdDeviation="1.117"/></filter><filter color-interpolation-filters="sRGB" filterUnits="userSpaceOnUse" height="38.565" id="tt-agy-f2" width="38.9" x="4.251" y="-13.493"><feFlood flood-opacity="0" result="BackgroundImageFix"/><feBlend in="SourceGraphic" in2="BackgroundImageFix" result="shape"/><feGaussianBlur stdDeviation="5.4"/></filter><filter color-interpolation-filters="sRGB" filterUnits="userSpaceOnUse" height="36.517" id="tt-agy-f3" width="40.955" x="-21.889" y="-10.592"><feFlood flood-opacity="0" result="BackgroundImageFix"/><feBlend in="SourceGraphic" in2="BackgroundImageFix" result="shape"/><feGaussianBlur stdDeviation="4.591"/></filter><filter color-interpolation-filters="sRGB" filterUnits="userSpaceOnUse" height="36.517" id="tt-agy-f4" width="40.955" x="-21.889" y="-10.592"><feFlood flood-opacity="0" result="BackgroundImageFix"/><feBlend in="SourceGraphic" in2="BackgroundImageFix" result="shape"/><feGaussianBlur stdDeviation="4.591"/></filter><filter color-interpolation-filters="sRGB" filterUnits="userSpaceOnUse" height="36.595" id="tt-agy-f5" width="36.632" x="-19.099" y="-10.278"><feFlood flood-opacity="0" result="BackgroundImageFix"/><feBlend in="SourceGraphic" in2="BackgroundImageFix" result="shape"/><feGaussianBlur stdDeviation="4.591"/></filter><filter color-interpolation-filters="sRGB" filterUnits="userSpaceOnUse" height="34.087" id="tt-agy-f6" width="33.533" x=".981" y="8.758"><feFlood flood-opacity="0" result="BackgroundImageFix"/><feBlend in="SourceGraphic" in2="BackgroundImageFix" result="shape"/><feGaussianBlur stdDeviation="4.363"/></filter><filter color-interpolation-filters="sRGB" filterUnits="userSpaceOnUse" height="35.276" id="tt-agy-f7" width="35.978" x="-6.143" y="-21.659"><feFlood flood-opacity="0" result="BackgroundImageFix"/><feBlend in="SourceGraphic" in2="BackgroundImageFix" result="shape"/><feGaussianBlur stdDeviation="3.954"/></filter><filter color-interpolation-filters="sRGB" filterUnits="userSpaceOnUse" height="46.523" id="tt-agy-f8" width="45.114" x="-11.96" y="-.46"><feFlood flood-opacity="0" result="BackgroundImageFix"/><feBlend in="SourceGraphic" in2="BackgroundImageFix" result="shape"/><feGaussianBlur stdDeviation="3.531"/></filter><filter color-interpolation-filters="sRGB" filterUnits="userSpaceOnUse" height="24.054" id="tt-agy-f9" width="25.094" x="10.485" y=".58"><feFlood flood-opacity="0" result="BackgroundImageFix"/><feBlend in="SourceGraphic" in2="BackgroundImageFix" result="shape"/><feGaussianBlur stdDeviation="3.159"/></filter><filter color-interpolation-filters="sRGB" filterUnits="userSpaceOnUse" height="30.007" id="tt-agy-f10" width="33.508" x="5.833" y="-12.467"><feFlood flood-opacity="0" result="BackgroundImageFix"/><feBlend in="SourceGraphic" in2="BackgroundImageFix" result="shape"/><feGaussianBlur stdDeviation="2.669"/></filter><filter color-interpolation-filters="sRGB" filterUnits="userSpaceOnUse" height="26.151" id="tt-agy-f11" width="22.194" x="-8.355" y="-8.876"><feFlood flood-opacity="0" result="BackgroundImageFix"/><feBlend in="SourceGraphic" in2="BackgroundImageFix" result="shape"/><feGaussianBlur stdDeviation="3.303"/></filter></defs></svg>"##,
);

/// Returns the authentic full-color brand icon for a given Coding Agent.
pub fn agent_icon(agent: AgentKind) -> &'static Icon {
    match agent {
        AgentKind::Claude => &AGENT_CLAUDE,
        AgentKind::Codex => &AGENT_CODEX,
        AgentKind::Agy => &AGENT_AGY,
    }
}

/// Dashboard 4-tile bento layout icon.
pub static NAV_DASHBOARD: Icon = Icon {
    name: "tt-nav-dashboard",
    view: 16.0,
    body: concat!(
        r#"<rect x="2" y="2" width="5" height="6" rx="1.2" stroke="currentColor" stroke-width="1.3"/>"#,
        r#"<rect x="9" y="2" width="5" height="4" rx="1.2" stroke="currentColor" stroke-width="1.3"/>"#,
        r#"<rect x="9" y="8" width="5" height="6" rx="1.2" stroke="currentColor" stroke-width="1.3"/>"#,
        r#"<rect x="2" y="10" width="5" height="4" rx="1.2" stroke="currentColor" stroke-width="1.3"/>"#,
    ),
};

/// List / activity rows icon for 「请求与会话」.
pub static NAV_DETAILS: Icon = Icon {
    name: "tt-nav-details",
    view: 16.0,
    body: concat!(
        r#"<path d="M5.75 4.25H13.75M5.75 8H13.75M5.75 11.75H13.75" stroke="currentColor" stroke-width="1.35" stroke-linecap="round"/>"#,
        r#"<circle cx="2.75" cy="4.25" r="0.9" fill="currentColor"/>"#,
        r#"<circle cx="2.75" cy="8" r="0.9" fill="currentColor"/>"#,
        r#"<circle cx="2.75" cy="11.75" r="0.9" fill="currentColor"/>"#,
    ),
};

/// Price tag icon for 「模型定价」.
pub static NAV_PRICING: Icon = Icon {
    name: "tt-nav-pricing",
    view: 16.0,
    body: concat!(
        r#"<path d="M2.25 8.2V3.5A1.25 1.25 0 0 1 3.5 2.25H8.2L13.65 7.7A1.25 1.25 0 0 1 13.65 9.45L9.45 13.65A1.25 1.25 0 0 1 7.7 13.65L2.25 8.2Z" stroke="currentColor" stroke-width="1.3" stroke-linejoin="round"/>"#,
        r#"<circle cx="5.5" cy="5.5" r="0.9" fill="currentColor"/>"#,
    ),
};

/// Two-track horizontal sliders icon for 「设置与诊断」 (clean breathing room at 14-15px).
pub static NAV_SETTINGS: Icon = Icon {
    name: "tt-nav-settings",
    view: 16.0,
    body: concat!(
        r#"<path d="M2.25 5H4.75M8.25 5H13.75M2.25 11H7.75M11.25 11H13.75" stroke="currentColor" stroke-width="1.35" stroke-linecap="round"/>"#,
        r#"<circle cx="6.5" cy="5" r="1.75" stroke="currentColor" stroke-width="1.35"/>"#,
        r#"<circle cx="9.5" cy="11" r="1.75" stroke="currentColor" stroke-width="1.35"/>"#,
    ),
};

/// Dual-arc sync / refresh icon for 「立即同步」 and 「重新扫描日志」.
pub static REFRESH: Icon = Icon {
    name: "tt-refresh",
    view: 16.0,
    body: concat!(
        r#"<path d="M3 7.5A5 5 0 0 1 11.8 4.4M12.2 2.2V4.7H9.7" stroke="currentColor" stroke-width="1.3" stroke-linecap="round" stroke-linejoin="round"/>"#,
        r#"<path d="M13 8.5A5 5 0 0 1 4.2 11.6M3.8 13.8V11.3H6.3" stroke="currentColor" stroke-width="1.3" stroke-linecap="round" stroke-linejoin="round"/>"#,
    ),
};

/// Cloud download icon for 「同步 models.dev」.
pub static CLOUD_SYNC: Icon = Icon {
    name: "tt-cloud-sync",
    view: 16.0,
    body: concat!(
        r#"<path d="M4.75 11H3.8A2.3 2.3 0 0 1 3.35 6.45A3.8 3.8 0 0 1 10.8 5.4A2.55 2.55 0 0 1 12.1 10.35" stroke="currentColor" stroke-width="1.3" stroke-linecap="round" stroke-linejoin="round"/>"#,
        r#"<path d="M8 7.5V13.5M6 11.5L8 13.5L10 11.5" stroke="currentColor" stroke-width="1.3" stroke-linecap="round" stroke-linejoin="round"/>"#,
    ),
};

/// Single-arc clockwise force-reload icon for 「强制刷新」.
pub static ROTATE_CW: Icon = Icon {
    name: "tt-rotate-cw",
    view: 16.0,
    body: r#"<path d="M13.25 8A5.25 5.25 0 1 1 11.7 4.25L13.5 6M13.5 2.75V6H10.25" stroke="currentColor" stroke-width="1.3" stroke-linecap="round" stroke-linejoin="round"/>"#,
};

/// Calculator icon for 「全量重算历史费用」 and row 「重算历史」.
pub static CALCULATOR: Icon = Icon {
    name: "tt-calculator",
    view: 16.0,
    body: concat!(
        r#"<rect x="3" y="2" width="10" height="12" rx="1.5" stroke="currentColor" stroke-width="1.3"/>"#,
        r#"<path d="M5.25 4.75H10.75" stroke="currentColor" stroke-width="1.3" stroke-linecap="round"/>"#,
        r#"<circle cx="5.75" cy="8.25" r="0.7" fill="currentColor"/>"#,
        r#"<circle cx="8" cy="8.25" r="0.7" fill="currentColor"/>"#,
        r#"<circle cx="10.25" cy="8.25" r="0.7" fill="currentColor"/>"#,
        r#"<circle cx="5.75" cy="11" r="0.7" fill="currentColor"/>"#,
        r#"<circle cx="8" cy="11" r="0.7" fill="currentColor"/>"#,
        r#"<circle cx="10.25" cy="11" r="0.7" fill="currentColor"/>"#,
    ),
};

/// Edit pencil icon for pricing override 「编辑」.
pub static PENCIL: Icon = Icon {
    name: "tt-pencil",
    view: 16.0,
    body: r#"<path d="M10.95 2.65A1.45 1.45 0 0 1 13 4.7L5.6 12.1L2.5 13L3.4 9.9L10.95 2.65ZM9.6 4L11.65 6.05" stroke="currentColor" stroke-width="1.3" stroke-linecap="round" stroke-linejoin="round"/>"#,
};

/// Undo / reset arrow icon for 「还原」.
pub static UNDO: Icon = Icon {
    name: "tt-undo",
    view: 16.0,
    body: r#"<path d="M5.5 3.75L2.75 6.5L5.5 9.25M3 6.5H9.5A3.25 3.25 0 1 1 9.5 13H7" stroke="currentColor" stroke-width="1.3" stroke-linecap="round" stroke-linejoin="round"/>"#,
};

/// Official Lucide `list-filter-plus` icon (`lucide-static` v1.93.0, ISC) for the model filter selector.
pub static LIST_FILTER_PLUS: Icon = Icon {
    name: "tt-lucide-list-filter-plus",
    view: 24.0,
    body: r#"<path d="M12 5H2M6 12h12M9 19h6M16 5h6M19 8V2" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"/>"#,
};

/// Neutral double-chevron indicator for unsorted clickable table headers.
pub static SORT_NONE: Icon = Icon {
    name: "tt-sort-none",
    view: 16.0,
    body: r#"<path d="M5.5 6.25L8 3.75L10.5 6.25M5.5 9.75L8 12.25L10.5 9.75" stroke="currentColor" stroke-width="1.25" stroke-linecap="round" stroke-linejoin="round"/>"#,
};

/// Active ascending sort arrow.
pub static SORT_ASC: Icon = Icon {
    name: "tt-sort-asc",
    view: 16.0,
    body: r#"<path d="M8 12.25V3.75M4.75 7L8 3.75L11.25 7" stroke="currentColor" stroke-width="1.45" stroke-linecap="round" stroke-linejoin="round"/>"#,
};

/// Active descending sort arrow.
pub static SORT_DESC: Icon = Icon {
    name: "tt-sort-desc",
    view: 16.0,
    body: r#"<path d="M8 3.75V12.25M4.75 9L8 12.25L11.25 9" stroke="currentColor" stroke-width="1.45" stroke-linecap="round" stroke-linejoin="round"/>"#,
};

/// External link icon for opening GitHub repository and release download pages.
pub static EXTERNAL_LINK: Icon = Icon {
    name: "tt-external-link",
    view: 16.0,
    body: concat!(
        r#"<path d="M9.5 2.75H13.25V6.5M13 3L7.5 8.5" stroke="currentColor" stroke-width="1.35" stroke-linecap="round" stroke-linejoin="round"/>"#,
        r#"<path d="M12.25 9.25V12A1.25 1.25 0 0 1 11 13.25H4A1.25 1.25 0 0 1 2.75 12V5A1.25 1.25 0 0 1 4 3.75H6.75" stroke="currentColor" stroke-width="1.3" stroke-linecap="round" stroke-linejoin="round"/>"#,
    ),
};

/// Open folder icon for opening local data/log directories in the OS file manager.
pub static FOLDER_OPEN: Icon = Icon {
    name: "tt-folder-open",
    view: 16.0,
    body: r#"<path d="M2.25 5.25V4A1.25 1.25 0 0 1 3.5 2.75H6.1L7.35 4.25H12.5A1.25 1.25 0 0 1 13.75 5.5V6.25M2.25 6.25H13.75L12.75 12.25A1.25 1.25 0 0 1 11.5 13.25H4.5A1.25 1.25 0 0 1 3.25 12.25L2.25 6.25Z" stroke="currentColor" stroke-width="1.25" stroke-linecap="round" stroke-linejoin="round"/>"#,
};
