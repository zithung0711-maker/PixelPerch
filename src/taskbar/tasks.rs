//! Which windows get a taskbar button, and how they group (pure).
//!
//! The rules are Alt+Tab's (and Windows' own taskbar's): a visible window
//! that is not cloaked (another virtual desktop, a suspended app) and is
//! either flagged as an app window or is an unowned, activatable,
//! non-tool window. Windows group by app: their AppUserModelID, else
//! their program; a window that matches a pin joins that pin's group.

/// Classes that never get a button: Windows' shell and our own windows.
pub const IGNORED_CLASSES: [&str; 12] = [
    "Shell_TrayWnd",
    "Shell_SecondaryTrayWnd",
    "Progman",
    "WorkerW",
    // Start, Search and Windows' other panels (Store apps' windows are
    // ApplicationFrameWindow).
    "Windows.UI.Core.CoreWindow",
    "PixelPerchBar",
    "PixelPerchFlyout",
    "PixelPerchTip",
    "PixelPerchPeek",
    "PixelPerchOverlay",
    "PixelPerchLeftEdge",
    "PixelPerchLeftPopup",
];

/// What the taskbar rules need to know about a window.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct WinFacts {
    pub visible: bool,
    pub cloaked: bool,
    pub owned: bool,
    pub tool: bool,
    pub app_window: bool,
    pub no_activate: bool,
    /// The window asked to be left off taskbars (`ITaskList_Deleted`).
    pub deleted: bool,
    pub class: String,
}

pub fn counts_as_task(f: &WinFacts) -> bool {
    f.visible
        && !f.cloaked
        && !f.deleted
        && !IGNORED_CLASSES.contains(&f.class.as_str())
        && (f.app_window || (!f.owned && !f.tool && !f.no_activate))
}

#[derive(Clone, Debug, PartialEq)]
pub struct TaskWindow {
    pub hwnd: isize,
    pub title: String,
    pub aumid: Option<String>,
    /// Full path of its program; empty when unknown.
    pub exe: String,
}

/// What identifies a pinned app's windows.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct PinKeys {
    pub aumid: Option<String>,
    pub exe: Option<String>,
}

fn same(a: &str, b: &str) -> bool {
    !a.is_empty() && a.to_lowercase() == b.to_lowercase()
}

pub fn matches_pin(w: &TaskWindow, p: &PinKeys) -> bool {
    let by_id = matches!((p.aumid.as_deref(), w.aumid.as_deref()), (Some(a), Some(b)) if same(a, b));
    by_id || p.exe.as_deref().is_some_and(|e| same(e, &w.exe))
}

/// The group an unpinned window joins.
pub fn window_key(w: &TaskWindow) -> String {
    match (w.aumid.as_deref(), w.exe.as_str()) {
        (Some(id), _) if !id.is_empty() => id.to_lowercase(),
        (_, exe) if !exe.is_empty() => exe.to_lowercase(),
        _ => format!("hwnd:{}", w.hwnd),
    }
}

fn pin_key(i: usize, p: &PinKeys) -> String {
    match (p.aumid.as_deref(), p.exe.as_deref()) {
        (Some(id), _) if !id.is_empty() => id.to_lowercase(),
        (_, Some(exe)) if !exe.is_empty() => exe.to_lowercase(),
        _ => format!("pin:{i}"),
    }
}

/// One button on the dock: a pinned app, or an app with open windows.
#[derive(Clone, Debug, PartialEq)]
pub struct Group {
    pub key: String,
    /// Its index in the pins.
    pub pin: Option<usize>,
    /// Its windows, in the order they arrived.
    pub windows: Vec<isize>,
    /// One of its windows asks for attention.
    pub flashing: bool,
}

/// The running windows and pins, grouped into buttons.
#[derive(Default)]
pub struct TaskList {
    pins: Vec<PinKeys>,
    /// Task windows in the order they arrived.
    windows: Vec<TaskWindow>,
    flashing: Vec<isize>,
    active: Option<isize>,
    /// The order the person gave unpinned apps (group keys); the rest
    /// follow as they arrive.
    order: Vec<String>,
    groups: Vec<Group>,
}

impl TaskList {
    pub fn new() -> TaskList {
        TaskList::default()
    }

    pub fn set_pins(&mut self, pins: Vec<PinKeys>) {
        self.pins = pins;
        self.rebuild();
    }

    /// Adds or updates a window; whether anything changed.
    pub fn upsert(&mut self, w: TaskWindow) -> bool {
        match self.windows.iter_mut().find(|x| x.hwnd == w.hwnd) {
            Some(old) if *old == w => return false,
            Some(old) => *old = w,
            None => self.windows.push(w),
        }
        self.rebuild();
        true
    }

    pub fn remove(&mut self, hwnd: isize) -> bool {
        let before = self.windows.len();
        self.windows.retain(|w| w.hwnd != hwnd);
        if self.windows.len() == before {
            return false;
        }
        self.flashing.retain(|h| *h != hwnd);
        if self.active == Some(hwnd) {
            self.active = None;
        }
        self.rebuild();
        true
    }

    /// The foreground window changed; activating a window ends its flashing.
    pub fn set_active(&mut self, hwnd: Option<isize>) -> bool {
        let mut changed = self.active != hwnd;
        self.active = hwnd;
        if let Some(h) = hwnd
            && self.flashing.contains(&h)
        {
            self.flashing.retain(|x| *x != h);
            self.mark_flashing();
            changed = true;
        }
        changed
    }

    pub fn flash(&mut self, hwnd: isize) -> bool {
        if self.flashing.contains(&hwnd) || !self.windows.iter().any(|w| w.hwnd == hwnd) {
            return false;
        }
        self.flashing.push(hwnd);
        self.mark_flashing();
        true
    }

    pub fn groups(&self) -> &[Group] {
        &self.groups
    }

    /// Every task window.
    pub fn handles(&self) -> impl Iterator<Item = isize> + '_ {
        self.windows.iter().map(|w| w.hwnd)
    }

    /// Compared with the windows that have a button by now: those to add, and
    /// those to take away.
    pub fn differences(&self, now: &[isize]) -> (Vec<isize>, Vec<isize>) {
        let come = now.iter().copied().filter(|h| self.window(*h).is_none()).collect();
        let gone = self.handles().filter(|h| !now.contains(h)).collect();
        (come, gone)
    }

    pub fn window(&self, hwnd: isize) -> Option<&TaskWindow> {
        self.windows.iter().find(|w| w.hwnd == hwnd)
    }

    pub fn active(&self) -> Option<isize> {
        self.active
    }

    /// Puts the unpinned app `key` where `target` is, which makes way.
    pub fn move_group(&mut self, key: &str, target: &str) {
        let keys: Vec<String> = self.groups.iter().filter(|g| g.pin.is_none()).map(|g| g.key.clone()).collect();
        let at = |k: &str| keys.iter().position(|x| x == k);
        if let (Some(from), Some(to)) = (at(key), at(target)) {
            self.order = super::drag::moved(&keys, from, to);
            self.rebuild();
        }
    }

    /// The index of the group holding `hwnd`.
    pub fn group_of(&self, hwnd: isize) -> Option<usize> {
        self.groups.iter().position(|g| g.windows.contains(&hwnd))
    }

    fn rebuild(&mut self) {
        let mut groups: Vec<Group> = self
            .pins
            .iter()
            .enumerate()
            .map(|(i, p)| Group { key: pin_key(i, p), pin: Some(i), windows: Vec::new(), flashing: false })
            .collect();
        for w in &self.windows {
            if let Some(i) = self.pins.iter().position(|p| matches_pin(w, p)) {
                groups[i].windows.push(w.hwnd);
                continue;
            }
            let key = window_key(w);
            match groups.iter_mut().find(|g| g.pin.is_none() && g.key == key) {
                Some(g) => g.windows.push(w.hwnd),
                None => groups.push(Group { key, pin: None, windows: vec![w.hwnd], flashing: false }),
            }
        }
        let place = |g: &Group| self.order.iter().position(|k| *k == g.key).unwrap_or(usize::MAX);
        groups.sort_by_key(|g| g.pin.map_or((1, place(g)), |p| (0, p)));
        self.groups = groups;
        self.mark_flashing();
    }

    fn mark_flashing(&mut self) {
        for g in &mut self.groups {
            g.flashing = g.windows.iter().any(|h| self.flashing.contains(h));
        }
    }
}

/// `groups` as the dock of one screen shows them: only windows `here`, and
/// only apps pinned or with such a window.
pub fn on_screen(groups: &[Group], here: impl Fn(isize) -> bool) -> Vec<Group> {
    groups
        .iter()
        .map(|g| Group { windows: g.windows.iter().copied().filter(|w| here(*w)).collect(), ..g.clone() })
        .filter(|g| g.pin.is_some() || !g.windows.is_empty())
        .collect()
}

/// What Win and a digit does with an app already running: the next of its
/// windows after the one in front, or minimises its only one.
pub fn number_action(g: &Group, active: Option<isize>) -> TaskClick {
    let front = active.and_then(|a| g.windows.iter().position(|w| *w == a));
    match (front, g.windows.len()) {
        (_, 0) => TaskClick::Launch,
        (Some(_), 1) => TaskClick::Minimize(g.windows[0]),
        (Some(i), n) => TaskClick::Activate(g.windows[(i + 1) % n]),
        (None, _) => TaskClick::Activate(g.windows[0]),
    }
}

/// What a left click on an app's button does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TaskClick {
    /// No windows: open the app.
    Launch,
    Activate(isize),
    /// Its only window is in front: minimise it.
    Minimize(isize),
    /// Several windows: let the user pick one.
    Choose,
}

pub fn click_action(g: &Group, active: Option<isize>) -> TaskClick {
    match g.windows.as_slice() {
        [] => TaskClick::Launch,
        [only] if Some(*only) == active => TaskClick::Minimize(*only),
        [only] => TaskClick::Activate(*only),
        _ => TaskClick::Choose,
    }
}

/// What a shell hook message means for the taskbar.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShellEvent {
    Created(isize),
    Destroyed(isize),
    /// The new foreground window; `None` when it is not a task window.
    Activated(Option<isize>),
    /// Its title or icon changed.
    Redraw(isize),
    Flash(isize),
}

/// Maps a shell hook code (`HSHELL_*`) and its lParam.
pub fn shell_event(code: usize, lparam: isize) -> Option<ShellEvent> {
    const CREATED: usize = 1;
    const DESTROYED: usize = 2;
    const ACTIVATED: usize = 4;
    const REDRAW: usize = 6;
    const HIGH_BIT: usize = 0x8000;
    match code {
        CREATED => Some(ShellEvent::Created(lparam)),
        DESTROYED => Some(ShellEvent::Destroyed(lparam)),
        ACTIVATED | 0x8004 => Some(ShellEvent::Activated((lparam != 0).then_some(lparam))),
        REDRAW => Some(ShellEvent::Redraw(lparam)),
        c if c == REDRAW | HIGH_BIT => Some(ShellEvent::Flash(lparam)),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn w(h: isize, exe: &str, aumid: Option<&str>) -> TaskWindow {
        TaskWindow { hwnd: h, title: format!("w{h}"), aumid: aumid.map(String::from), exe: exe.into() }
    }

    fn pin_exe(exe: &str) -> PinKeys {
        PinKeys { aumid: None, exe: Some(exe.into()) }
    }

    #[test]
    fn alt_tab_rules_decide_which_windows_are_tasks() {
        let base = WinFacts { visible: true, class: "X".into(), ..WinFacts::default() };
        assert!(counts_as_task(&base));
        assert!(!counts_as_task(&WinFacts { tool: true, ..base.clone() }));
        assert!(counts_as_task(&WinFacts { tool: true, app_window: true, ..base.clone() }));
        assert!(!counts_as_task(&WinFacts { owned: true, ..base.clone() }));
        assert!(counts_as_task(&WinFacts { owned: true, app_window: true, ..base.clone() }));
        assert!(!counts_as_task(&WinFacts { cloaked: true, ..base.clone() }));
        assert!(!counts_as_task(&WinFacts { visible: false, ..base.clone() }));
        assert!(!counts_as_task(&WinFacts { no_activate: true, ..base.clone() }));
        assert!(!counts_as_task(&WinFacts { deleted: true, app_window: true, ..base.clone() }));
        assert!(!counts_as_task(&WinFacts { class: "Progman".into(), ..base }));
    }

    #[test]
    fn start_and_search_never_get_a_button() {
        // Both uncloak a plain top-level window while Start is open.
        let start = WinFacts { visible: true, class: "Windows.UI.Core.CoreWindow".into(), ..WinFacts::default() };
        assert!(!counts_as_task(&start));
        // Store apps live in this frame, and keep their button.
        assert!(counts_as_task(&WinFacts { class: "ApplicationFrameWindow".into(), ..start }));
    }

    #[test]
    fn windows_of_one_app_share_a_group_and_pins_come_first_in_pin_order() {
        let mut t = TaskList::new();
        t.set_pins(vec![pin_exe("c:\\b.exe"), PinKeys { aumid: Some("App.A".into()), exe: None }]);
        t.upsert(w(1, "C:\\Z.exe", None));
        t.upsert(w(2, "C:\\a.exe", Some("app.a")));
        t.upsert(w(3, "c:\\z.exe", None));
        let keys: Vec<_> = t.groups().iter().map(|g| (g.pin, g.windows.clone())).collect();
        assert_eq!(keys, vec![(Some(0), vec![]), (Some(1), vec![2]), (None, vec![1, 3])]);
    }

    #[test]
    fn unpinned_apps_keep_the_order_they_are_dragged_into() {
        let mut t = TaskList::new();
        t.set_pins(vec![pin_exe(r"C:\p.exe")]);
        for (h, exe) in [(1, r"c:\a.exe"), (2, r"c:\b.exe"), (3, r"c:\c.exe")] {
            t.upsert(w(h, exe, None));
        }
        t.move_group(r"c:\c.exe", r"c:\a.exe");
        // A new app comes last, and pins stay in front.
        t.upsert(w(4, r"c:\d.exe", None));
        let order: Vec<_> = t.groups().iter().map(|g| g.windows.clone()).collect();
        assert_eq!(order, vec![vec![], vec![3], vec![1], vec![2], vec![4]]);
    }

    #[test]
    fn a_screens_dock_shows_its_own_windows_and_every_pin() {
        let g = |key: &str, pin, windows: &[isize]| Group { key: key.into(), pin, windows: windows.to_vec(), flashing: false };
        let all = [g("p", Some(0), &[1]), g("a", None, &[2, 3]), g("b", None, &[4])];
        let here = on_screen(&all, |w| w == 3);
        assert_eq!(here, vec![g("p", Some(0), &[]), g("a", None, &[3])]);
    }

    #[test]
    fn win_and_a_digit_opens_cycles_and_minimises() {
        let g = |windows: &[isize]| Group { key: "a".into(), pin: None, windows: windows.to_vec(), flashing: false };
        assert_eq!(number_action(&g(&[]), None), TaskClick::Launch);
        assert_eq!(number_action(&g(&[1]), Some(9)), TaskClick::Activate(1));
        assert_eq!(number_action(&g(&[1]), Some(1)), TaskClick::Minimize(1));
        assert_eq!(number_action(&g(&[1, 2]), Some(2)), TaskClick::Activate(1));
    }

    #[test]
    fn a_pinned_app_keeps_its_slot_when_its_last_window_closes() {
        let mut t = TaskList::new();
        t.set_pins(vec![pin_exe("C:\\a.exe")]);
        assert!(t.upsert(w(1, "c:\\A.exe", None)));
        assert!(t.remove(1));
        assert_eq!(t.groups().len(), 1);
        assert_eq!((t.groups()[0].pin, t.groups()[0].windows.len()), (Some(0), 0));
    }

    #[test]
    fn an_unpinned_app_disappears_with_its_last_window() {
        let mut t = TaskList::new();
        t.upsert(w(1, "C:\\a.exe", None));
        assert!(t.remove(1));
        assert!(t.groups().is_empty());
        assert!(!t.remove(1));
    }

    #[test]
    fn a_window_that_changes_app_moves_group_and_a_repeat_changes_nothing() {
        let mut t = TaskList::new();
        assert!(t.upsert(w(1, "C:\\a.exe", None)));
        assert!(!t.upsert(w(1, "C:\\a.exe", None)));
        assert!(t.upsert(w(1, "C:\\b.exe", None)));
        assert_eq!(t.groups().len(), 1);
        assert_eq!(t.groups()[0].key, "c:\\b.exe");
    }

    #[test]
    fn a_second_look_finds_what_was_never_reported() {
        let mut t = TaskList::new();
        t.upsert(w(1, r"C:\a.exe", None));
        t.upsert(w(2, r"C:\b.exe", None));
        assert_eq!(t.differences(&[2, 1]), (vec![], vec![]));
        assert_eq!(t.differences(&[3, 2]), (vec![3], vec![1]));
    }

    #[test]
    fn flashing_stops_when_the_window_is_activated() {
        let mut t = TaskList::new();
        t.upsert(w(1, "C:\\a.exe", None));
        assert!(t.flash(1));
        assert!(t.groups()[0].flashing);
        assert!(t.set_active(Some(1)));
        assert!(!t.groups()[0].flashing);
        assert_eq!(t.active(), Some(1));
        assert!(!t.flash(42));
    }

    #[test]
    fn group_key_falls_back_to_the_window_when_the_exe_is_unknown() {
        assert_eq!(window_key(&w(77, "", None)), "hwnd:77");
        assert_eq!(window_key(&w(5, "C:\\X.exe", Some("Pkg!App"))), "pkg!app");
        assert_eq!(window_key(&w(5, "C:\\X.exe", None)), "c:\\x.exe");
    }

    #[test]
    fn pins_match_by_app_id_or_program_ignoring_case() {
        assert!(matches_pin(&w(1, "C:\\X.exe", None), &pin_exe("c:\\x.EXE")));
        assert!(matches_pin(&w(1, "", Some("Pkg!App")), &PinKeys { aumid: Some("pkg!app".into()), exe: None }));
        assert!(!matches_pin(&w(1, "C:\\X.exe", None), &PinKeys::default()));
        assert!(!matches_pin(&w(1, "", None), &PinKeys { aumid: None, exe: Some(String::new()) }));
    }

    #[test]
    fn shell_hook_codes_map_to_events() {
        assert_eq!(shell_event(1, 9), Some(ShellEvent::Created(9)));
        assert_eq!(shell_event(2, 9), Some(ShellEvent::Destroyed(9)));
        assert_eq!(shell_event(4, 9), Some(ShellEvent::Activated(Some(9))));
        assert_eq!(shell_event(0x8004, 0), Some(ShellEvent::Activated(None)));
        assert_eq!(shell_event(6, 9), Some(ShellEvent::Redraw(9)));
        assert_eq!(shell_event(0x8006, 9), Some(ShellEvent::Flash(9)));
        assert_eq!(shell_event(12, 9), None);
    }

    #[test]
    fn clicking_a_group_launches_activates_minimises_or_offers_a_choice() {
        let g = |w: Vec<isize>| Group { key: "k".into(), pin: Some(0), windows: w, flashing: false };
        assert_eq!(click_action(&g(vec![]), None), TaskClick::Launch);
        assert_eq!(click_action(&g(vec![5]), Some(9)), TaskClick::Activate(5));
        assert_eq!(click_action(&g(vec![5]), Some(5)), TaskClick::Minimize(5));
        assert_eq!(click_action(&g(vec![5, 6]), Some(5)), TaskClick::Choose);
    }

    #[test]
    fn a_window_is_found_in_its_group() {
        let mut t = TaskList::new();
        t.upsert(w(1, "c:\\a.exe", None));
        t.upsert(w(2, "c:\\b.exe", None));
        t.upsert(w(3, "c:\\a.exe", None));
        assert_eq!((t.group_of(3), t.group_of(2), t.group_of(9)), (Some(0), Some(1), None));
    }
}
