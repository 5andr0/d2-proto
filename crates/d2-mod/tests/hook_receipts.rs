use d2_mod::{DispatchReport, HookFlow, HookHandle, HookRegistry, Phase};
use serde_json::json;

const HOOK: &str = "mod:input.key";

fn listen(registry: &HookRegistry, name: &'static str) -> HookHandle {
    registry.register_json(HOOK, name, Phase::Before, 0, move |event| {
        event["seen"].as_array_mut().unwrap().push(json!(name));
        HookFlow::Continue
    })
}

#[test]
fn release_reaches_only_surviving_registrations() {
    let hooks = HookRegistry::new();
    let a = listen(&hooks, "a");
    let b = listen(&hooks, "b");
    let mut press = json!({"seen": []});
    let (report, receipt) = hooks.dispatch_json_with_receipt(HOOK, &mut press);
    assert_eq!(report.invoked, 2);
    assert_eq!(receipt.handles(), &[a, b]);
    assert_eq!(press["seen"], json!(["a", "b"]));

    assert!(hooks.deregister(b));
    let replacement = listen(&hooks, "b");
    assert_ne!(replacement, b);
    listen(&hooks, "c");
    hooks.register_json("mod:input.other", "a", Phase::Before, 0, |_| {
        panic!("receipt changed hooks")
    });
    let mut release = json!({"seen": []});
    assert_eq!(hooks.dispatch_json_to(&receipt, &mut release).invoked, 1);
    assert_eq!(release["seen"], json!(["a"]));

    assert!(hooks.deregister(a));
    assert_eq!(
        hooks.dispatch_json_to(&receipt, &mut release),
        DispatchReport::unchanged()
    );
    assert_eq!(release["seen"], json!(["a"]));
}

#[test]
fn empty_and_foreign_receipts_never_broadcast() {
    let hooks = HookRegistry::new();
    let mut event = json!({"seen": []});
    let (report, empty) = hooks.dispatch_json_with_receipt(HOOK, &mut event);
    assert!(empty.is_empty());
    assert_eq!(report, DispatchReport::unchanged());
    let first = listen(&hooks, "first");
    assert_eq!(
        hooks.dispatch_json_to(&empty, &mut event),
        DispatchReport::unchanged()
    );
    let (_, receipt) = hooks.dispatch_json_with_receipt(HOOK, &mut event);
    drop(hooks);

    let other = HookRegistry::new();
    assert_eq!(listen(&other, "other"), first);
    assert_eq!(
        other.dispatch_json_to(&receipt, &mut event),
        DispatchReport::unchanged()
    );
    assert_eq!(event["seen"], json!(["first"]));
}

#[test]
fn receipts_follow_dispatch_order_errors_and_cancellation() {
    let hooks = HookRegistry::new();
    // Register out of order. An error is isolated, and cancellation stops the snapshot.
    hooks.register_json(HOOK, "last", Phase::After, 0, |_| {
        panic!("after cancellation")
    });
    let stop = hooks.register_json(HOOK, "stop", Phase::Before, 1, |event| {
        event["seen"].as_array_mut().unwrap().push(json!("stop"));
        HookFlow::Cancel
    });
    let bad = hooks.register_serialized(HOOK, "bad", Phase::Before, -1, |_| Err("failed".into()));
    let first = listen(&hooks, "first");
    let mut press = json!({"seen": []});
    let (report, receipt) = hooks.dispatch_json_with_receipt(HOOK, &mut press);
    assert_eq!(receipt.handles(), &[bad, first, stop]);
    assert_eq!(report.invoked, 3);
    assert!(report.cancelled);
    assert_eq!(report.errors.len(), 1);
    assert_eq!(report.errors[0].handle, bad);
    assert_eq!(press["seen"], json!(["first", "stop"]));
    let mut plain = json!({"seen": []});
    assert_eq!(hooks.dispatch_json(HOOK, &mut plain), report);
    assert_eq!(plain, press);
    let mut release = json!({"seen": []});
    assert_eq!(hooks.dispatch_json_to(&receipt, &mut release), report);
    assert_eq!(release, press);

    // The listener skipped during the press is still registered after the canceller leaves.
    assert!(hooks.deregister(stop));
    let mut release = json!({"seen": []});
    let report = hooks.dispatch_json_to(&receipt, &mut release);
    assert_eq!(report.invoked, 2);
    assert!(!report.cancelled);
    assert_eq!(report.errors[0].handle, bad);
    assert_eq!(release["seen"], json!(["first"]));
}

#[test]
fn release_can_cancel_before_another_survivor() {
    let hooks = HookRegistry::new();
    hooks.register_json(HOOK, "gate", Phase::Before, -1, |event| {
        if event["down"] == true {
            HookFlow::Continue
        } else {
            HookFlow::Cancel
        }
    });
    listen(&hooks, "later");
    let (_, receipt) = hooks.dispatch_json_with_receipt(HOOK, &mut json!({"down":true,"seen":[]}));
    assert_eq!(receipt.handles().len(), 2);
    let mut release = json!({"down":false,"seen":[]});
    let report = hooks.dispatch_json_to(&receipt, &mut release);
    assert!(report.cancelled);
    assert_eq!(report.invoked, 1);
    assert_eq!(release["seen"], json!([]));
}
