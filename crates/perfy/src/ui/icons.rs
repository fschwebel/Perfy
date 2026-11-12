//! The Lucide icons the window embeds (DEC-174): one constant per name of `assets/fonts/icons.txt`, at the code point
//! of `lucide-static` 1.61.0 `font/codepoints.json`. An icon is drawn as a character of the icon font, which every
//! family of `ui::fonts::embedded` holds; it is decoration and never part of an accessible name. To add one: add its
//! name to `icons.txt`, cut the fonts again (assets/fonts/README.md) and add its constant here.

/// `activity`
pub const ACTIVITY: char = '\u{e038}';
/// `chart-line`
pub const CHART_LINE: char = '\u{e2a5}';
/// `chart-gantt`
pub const CHART_GANTT: char = '\u{e624}';
/// `history`
pub const HISTORY: char = '\u{e1f5}';
/// `scale`
pub const SCALE: char = '\u{e212}';
/// `boxes`
pub const BOXES: char = '\u{e2d0}';
/// `lightbulb`
pub const LIGHTBULB: char = '\u{e1c2}';
/// `thermometer`
pub const THERMOMETER: char = '\u{e186}';
/// `graduation-cap`
pub const GRADUATION_CAP: char = '\u{e234}';
/// `settings`
pub const SETTINGS: char = '\u{e154}';
/// `cpu`
pub const CPU: char = '\u{e0a9}';
/// `memory-stick`
pub const MEMORY_STICK: char = '\u{e445}';
/// `monitor`
pub const MONITOR: char = '\u{e11d}';
/// `hard-drive`
pub const HARD_DRIVE: char = '\u{e0ed}';
/// `fan`
pub const FAN: char = '\u{e379}';
/// `zap`
pub const ZAP: char = '\u{e1b4}';
/// `gamepad-2`
pub const GAMEPAD_2: char = '\u{e0df}';
/// `microchip`
pub const MICROCHIP: char = '\u{e61a}';
/// `laptop`
pub const LAPTOP: char = '\u{e1cd}';
/// `app-window`
pub const APP_WINDOW: char = '\u{e426}';
/// `book-open`
pub const BOOK_OPEN: char = '\u{e05f}';
/// `book-open-text`
pub const BOOK_OPEN_TEXT: char = '\u{e54a}';
/// `heart-pulse`
pub const HEART_PULSE: char = '\u{e36e}';
/// `gauge`
pub const GAUGE: char = '\u{e1bf}';
/// `info`
pub const INFO: char = '\u{e0f9}';
/// `triangle-alert`
pub const TRIANGLE_ALERT: char = '\u{e193}';
/// `circle-alert`
pub const CIRCLE_ALERT: char = '\u{e077}';
/// `circle-check`
pub const CIRCLE_CHECK: char = '\u{e226}';
/// `circle-x`
pub const CIRCLE_X: char = '\u{e084}';
/// `circle-help`
pub const CIRCLE_HELP: char = '\u{e082}';
/// `octagon-alert`
pub const OCTAGON_ALERT: char = '\u{e127}';
/// `x`
pub const X: char = '\u{e1b2}';
/// `check`
pub const CHECK: char = '\u{e06c}';
/// `plus`
pub const PLUS: char = '\u{e13d}';
/// `minus`
pub const MINUS: char = '\u{e11c}';
/// `arrow-left`
pub const ARROW_LEFT: char = '\u{e048}';
/// `arrow-right`
pub const ARROW_RIGHT: char = '\u{e049}';
/// `chevron-left`
pub const CHEVRON_LEFT: char = '\u{e06e}';
/// `chevron-right`
pub const CHEVRON_RIGHT: char = '\u{e06f}';
/// `chevron-up`
pub const CHEVRON_UP: char = '\u{e070}';
/// `chevron-down`
pub const CHEVRON_DOWN: char = '\u{e06d}';
/// `external-link`
pub const EXTERNAL_LINK: char = '\u{e0b9}';
/// `search`
pub const SEARCH: char = '\u{e151}';
/// `file-text`
pub const FILE_TEXT: char = '\u{e0cc}';
/// `download`
pub const DOWNLOAD: char = '\u{e0b2}';
/// `copy`
pub const COPY: char = '\u{e09e}';
/// `refresh-cw`
pub const REFRESH_CW: char = '\u{e145}';
/// `sun`
pub const SUN: char = '\u{e178}';
/// `moon`
pub const MOON: char = '\u{e11e}';
/// `sun-moon`
pub const SUN_MOON: char = '\u{e2b2}';
/// `eye`
pub const EYE: char = '\u{e0ba}';
/// `eye-off`
pub const EYE_OFF: char = '\u{e0bb}';
/// `funnel`
pub const FUNNEL: char = '\u{e0dc}';
/// `calendar`
pub const CALENDAR: char = '\u{e063}';
/// `clock`
pub const CLOCK: char = '\u{e087}';
/// `timer`
pub const TIMER: char = '\u{e1e0}';
/// `play`
pub const PLAY: char = '\u{e13c}';
/// `pause`
pub const PAUSE: char = '\u{e12e}';
/// `square`
pub const SQUARE: char = '\u{e167}';
/// `flame`
pub const FLAME: char = '\u{e0d2}';
/// `network`
pub const NETWORK: char = '\u{e125}';
/// `usb`
pub const USB: char = '\u{e356}';
/// `battery`
pub const BATTERY: char = '\u{e053}';
/// `battery-charging`
pub const BATTERY_CHARGING: char = '\u{e054}';
/// `plug`
pub const PLUG: char = '\u{e37f}';
/// `power`
pub const POWER: char = '\u{e140}';
/// `cable`
pub const CABLE: char = '\u{e4e3}';
/// `circuit-board`
pub const CIRCUIT_BOARD: char = '\u{e403}';
/// `layers`
pub const LAYERS: char = '\u{e529}';
/// `server`
pub const SERVER: char = '\u{e153}';
/// `list`
pub const LIST: char = '\u{e106}';
/// `list-checks`
pub const LIST_CHECKS: char = '\u{e1d0}';
/// `layout-grid`
pub const LAYOUT_GRID: char = '\u{e0ff}';
/// `panel-left`
pub const PANEL_LEFT: char = '\u{e12a}';
/// `ellipsis`
pub const ELLIPSIS: char = '\u{e0b6}';
/// `link`
pub const LINK: char = '\u{e102}';
/// `pin`
pub const PIN: char = '\u{e259}';
/// `bell`
pub const BELL: char = '\u{e059}';
/// `sparkles`
pub const SPARKLES: char = '\u{e412}';
/// `wrench`
pub const WRENCH: char = '\u{e1b1}';
/// `shield`
pub const SHIELD: char = '\u{e158}';
/// `shield-check`
pub const SHIELD_CHECK: char = '\u{e1ff}';
/// `git-compare`
pub const GIT_COMPARE: char = '\u{e359}';
/// `waves`
pub const WAVES: char = '\u{e283}';
/// `dot`
pub const DOT: char = '\u{e44f}';
/// `circle`
pub const CIRCLE: char = '\u{e076}';

/// Every icon with its Lucide name, in the order of `icons.txt`.
pub const ALL: &[(&str, char)] = &[
    ("activity", ACTIVITY),
    ("chart-line", CHART_LINE),
    ("chart-gantt", CHART_GANTT),
    ("history", HISTORY),
    ("scale", SCALE),
    ("boxes", BOXES),
    ("lightbulb", LIGHTBULB),
    ("thermometer", THERMOMETER),
    ("graduation-cap", GRADUATION_CAP),
    ("settings", SETTINGS),
    ("cpu", CPU),
    ("memory-stick", MEMORY_STICK),
    ("monitor", MONITOR),
    ("hard-drive", HARD_DRIVE),
    ("fan", FAN),
    ("zap", ZAP),
    ("gamepad-2", GAMEPAD_2),
    ("microchip", MICROCHIP),
    ("laptop", LAPTOP),
    ("app-window", APP_WINDOW),
    ("book-open", BOOK_OPEN),
    ("book-open-text", BOOK_OPEN_TEXT),
    ("heart-pulse", HEART_PULSE),
    ("gauge", GAUGE),
    ("info", INFO),
    ("triangle-alert", TRIANGLE_ALERT),
    ("circle-alert", CIRCLE_ALERT),
    ("circle-check", CIRCLE_CHECK),
    ("circle-x", CIRCLE_X),
    ("circle-help", CIRCLE_HELP),
    ("octagon-alert", OCTAGON_ALERT),
    ("x", X),
    ("check", CHECK),
    ("plus", PLUS),
    ("minus", MINUS),
    ("arrow-left", ARROW_LEFT),
    ("arrow-right", ARROW_RIGHT),
    ("chevron-left", CHEVRON_LEFT),
    ("chevron-right", CHEVRON_RIGHT),
    ("chevron-up", CHEVRON_UP),
    ("chevron-down", CHEVRON_DOWN),
    ("external-link", EXTERNAL_LINK),
    ("search", SEARCH),
    ("file-text", FILE_TEXT),
    ("download", DOWNLOAD),
    ("copy", COPY),
    ("refresh-cw", REFRESH_CW),
    ("sun", SUN),
    ("moon", MOON),
    ("sun-moon", SUN_MOON),
    ("eye", EYE),
    ("eye-off", EYE_OFF),
    ("funnel", FUNNEL),
    ("calendar", CALENDAR),
    ("clock", CLOCK),
    ("timer", TIMER),
    ("play", PLAY),
    ("pause", PAUSE),
    ("square", SQUARE),
    ("flame", FLAME),
    ("network", NETWORK),
    ("usb", USB),
    ("battery", BATTERY),
    ("battery-charging", BATTERY_CHARGING),
    ("plug", PLUG),
    ("power", POWER),
    ("cable", CABLE),
    ("circuit-board", CIRCUIT_BOARD),
    ("layers", LAYERS),
    ("server", SERVER),
    ("list", LIST),
    ("list-checks", LIST_CHECKS),
    ("layout-grid", LAYOUT_GRID),
    ("panel-left", PANEL_LEFT),
    ("ellipsis", ELLIPSIS),
    ("link", LINK),
    ("pin", PIN),
    ("bell", BELL),
    ("sparkles", SPARKLES),
    ("wrench", WRENCH),
    ("shield", SHIELD),
    ("shield-check", SHIELD_CHECK),
    ("git-compare", GIT_COMPARE),
    ("waves", WAVES),
    ("dot", DOT),
    ("circle", CIRCLE),
];
