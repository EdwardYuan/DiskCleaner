use super::*;
use commands::Runner;
use std::cell::{Cell, RefCell};

#[derive(Default)]
struct Fake {
    calls: RefCell<Vec<Vec<String>>>,
    gone: Cell<bool>,
    failure: Cell<Option<&'static str>>,
    deny: Cell<bool>,
    fail_after_write: bool,
}
impl Runner for Fake {
    fn run(&self, _tool: &str, args: &[&str], write: bool) -> Result<String, String> {
        if write {
            self.calls
                .borrow_mut()
                .push(args.iter().map(|s| s.to_string()).collect());
            if self.deny.get() {
                return Err("authorization denied".into());
            }
            self.gone.set(true);
            if self.fail_after_write {
                self.failure.set(Some("postcheck timeout"));
            }
            return Ok("done".into());
        }
        if let Some(err) = self.failure.get() {
            return Err(err.into());
        }
        if self.gone.get() {
            return Ok(String::new());
        }
        let output = match args {
            ["list", "--all"] => concat!(
                "Name Version Rev Tracking Publisher Notes\n",
                "foo 1.0 5 latest/stable pub disabled\n",
                "foo 2.0 6 stable pub -\n--bad 2 3 stable pub disabled"
            )
            .into(),
            ["--version"] => "Flatpak".into(),
            ["-I", "-c", _] => concat!(
                "user runtime/org.example.Test/x86_64/1.0 abc123\n",
                "user app/org.example.User/x86_64/1.0 bad"
            )
            .into(),
            ["container", "ls", ..] => "a".repeat(64),
            ["container", "inspect", ..] => "exited 2025-01-01".into(),
            ["image", "ls", ..] => format!("sha256:{}", "b".repeat(64)),
            ["volume", "ls", ..] => "db\n--bad\n../../tmp".into(),
            ["volume", "inspect", ..] => "2024-01-01 /volumes/db".into(),
            ["buildx", "du", ..] => "build123 true\nactive false".into(),
            _ => panic!("unhandled {args:?}"),
        };
        Ok(output)
    }
}
#[test]
fn only_exact_arguments_and_postcheck() {
    for rule in [Flatpak, Container, Volume, Builder, Image, Snap] {
        let r = Fake::default();
        let items = commands::list(&r, rule).unwrap();
        assert_eq!(items.len(), 1);
        let item = &items[0];
        assert!(item.describe().contains("大小未知"));
        assert!(r.calls.borrow().is_empty());
        if rule == Snap {
            commands::snap_action(&r, item.fingerprint()).unwrap();
        } else {
            commands::execute(&r, item, &AtomicBool::new(false)).unwrap();
        }
        let calls = r.calls.borrow();
        assert_eq!(calls.len(), 1);
        let args = calls[0].join(" ");
        let expected:String=match rule{
 Flatpak=>"uninstall --user --runtime --no-related --noninteractive -y runtime/org.example.Test/x86_64/1.0".into(),
 Container=>format!("container rm {}",item.target()),
 Image=>format!("image rm --no-prune {}",item.target()),
 Volume=>"volume rm db".into(),
 Builder=>"buildx prune --builder default --filter id=build123 --force".into(),
 Snap=>"remove foo --revision=5".into(),_=>unreachable!()};
        assert_eq!(args, expected);
    }
}
#[test]
fn failed_probes_and_drift_never_write() {
    for rule in [Flatpak, Container, Volume, Builder, Image, Snap] {
        let r = Fake::default();
        let item = commands::list(&r, rule).unwrap().pop().unwrap();
        for failure in ["missing", "timeout", "denied"] {
            r.failure.set(Some(failure));
            assert!(commands::recheck(&r, &item, &AtomicBool::new(false)).is_err());
        }
        r.failure.set(None);
        assert!(commands::recheck(&r, &item, &AtomicBool::new(true)).is_err());
        r.gone.set(true);
        assert!(commands::recheck(&r, &item, &AtomicBool::new(false)).is_err());
        assert!(r.calls.borrow().is_empty());
        r.gone.set(false);
        r.deny.set(true);
        if rule == Snap {
            assert!(commands::snap_action(&r, item.fingerprint()).is_err())
        } else {
            assert!(commands::execute(&r, &item, &AtomicBool::new(false)).is_err())
        }
        assert_eq!(r.calls.borrow().len(), 1);
    }
}
#[test]
fn stable_order_and_inert_candidates() {
    let mut result = Inventory::default();
    commands::discover(
        &Fake::default(),
        &AtomicBool::new(false),
        false,
        &mut result,
    );
    result.normalize();
    let expected = result.candidates.clone();
    result.candidates.reverse();
    result.normalize();
    assert_eq!(result.candidates, expected);
    let item = Candidate {
        paths: Default::default(),
        rule: Dependency,
        target: "node_modules".into(),
        bytes: None,
        version: String::new(),
        action: Action::Inspect,
    };
    assert!(execute(item, &[], &AtomicBool::new(false)).is_err());
    assert!(helper(&["/bin/sh".into(), "a".repeat(64)]).is_err());
}

#[test]
fn flatpak_sandbox_reports_host_only_scopes_as_unavailable() {
    let mut result = Inventory::default();
    commands::discover(&Fake::default(), &AtomicBool::new(false), true, &mut result);
    for rule in [Snap, Flatpak] {
        assert!(result.candidates.iter().all(|c| c.rule != rule));
        assert!(
            result
                .notes
                .iter()
                .any(|n| n.rule == Some(rule) && n.text.contains("Flatpak")),
            "missing note for {rule:?}"
        );
    }
    assert!(result.candidates.iter().any(|c| c.rule == Container));
    for rule in [Apt, Font, Journal, Snap, Flatpak] {
        assert!(sandbox_block(rule, true).is_some(), "{rule:?}");
        assert!(sandbox_block(rule, false).is_none(), "{rule:?}");
    }
    for rule in [
        Thumbnail, Firefox, Chromium, Pip, Npm, Build, Dependency, GoMod, Container, Image, Volume,
        Builder,
    ] {
        assert!(sandbox_block(rule, true).is_none(), "{rule:?}");
    }
}

#[test]
fn flatpak_cleanup_gets_its_own_tab() {
    assert_eq!(Snap.category(), Category::Snap);
    assert_eq!(Flatpak.category(), Category::Flatpak);
    assert_ne!(Snap.category(), Flatpak.category());
    assert!(Category::Snap.label().contains("Snap"));
    assert!(Category::Flatpak.label().contains("Flatpak"));
    let mut result = Inventory::default();
    commands::discover(
        &Fake::default(),
        &AtomicBool::new(false),
        false,
        &mut result,
    );
    let flatpak = result
        .candidates
        .iter()
        .find(|item| item.rule == Flatpak)
        .unwrap();
    assert_eq!(flatpak.rule().category(), Category::Flatpak);
    let snap = result
        .candidates
        .iter()
        .find(|item| item.rule == Snap)
        .unwrap();
    assert_eq!(snap.rule().category(), Category::Snap);
}

#[test]
fn flatpak_batch_rejects_other_rules() {
    let item = Candidate {
        paths: Default::default(),
        rule: Snap,
        target: "foo 1.0".into(),
        bytes: None,
        version: String::new(),
        action: Action::Tool,
    };
    let report = execute_flatpak(vec![item], &AtomicBool::new(false));
    assert_eq!(report.len(), 1);
    assert_eq!(report[0].0, "foo 1.0");
    assert!(report[0].1.is_err());
}

#[test]
fn postcheck_timeout_does_not_repeat_a_destructive_call() {
    for rule in [Flatpak, Container, Volume, Builder, Image, Snap] {
        let r = Fake {
            fail_after_write: true,
            ..Default::default()
        };
        let item = commands::list(&r, rule).unwrap().pop().unwrap();
        let result = if rule == Snap {
            commands::snap_action(&r, item.fingerprint())
        } else {
            commands::execute(&r, &item, &AtomicBool::new(false))
        };
        assert!(result.is_err());
        assert_eq!(r.calls.borrow().len(), 1);
    }
}
