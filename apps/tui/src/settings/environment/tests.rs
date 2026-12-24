use crate::testing::{
    FromMachine, WholeList, among, earlier, in_settings, machine_requests, mark, project, settled, thread_page,
};
use lithium_client::data::{
    CheckoutId, EnvironmentAction, EnvironmentCheckout, EnvironmentChoices, ProjectEnvironment, SharedFiles,
};
use lithium_client::link::MachinesReply;
use lithium_client::machine::Machine;
use lithium_protocol::machines::{MachinesAnswer, MachinesRequest};
use lithium_protocol::{MemberId, ProjectId};
use opentui::testing::TestApp;

fn editor() -> (TestApp, ProjectEnvironment) {
    let (app, machines, _) = among(100, 32, thread_page(earlier()), &["Studio"], |_| Machine::HERE);
    let project = project("/work/Atlas");
    let here = CheckoutId { member: MemberId("studio".into()), project: project.id };
    let peer = CheckoutId { member: MemberId("desk".into()), project: ProjectId(81) };
    let status = ProjectEnvironment {
        here: here.clone(),
        folder: project.folder.clone(),
        grouped: true,
        checkouts: vec![
            EnvironmentCheckout { id: here.clone(), machine: None, available: true },
            EnvironmentCheckout { id: peer.clone(), machine: Some("Desktop".into()), available: true },
        ],
        choices: EnvironmentChoices {
            shared: SharedFiles { files: [".env".into()].into(), participants: [here, peer].into() },
            local: [".env.local".into()].into(),
        },
        candidates: vec![".env".into(), ".env.local".into(), "config/development.json".into()],
        status: [(".env".into(), "Current".into()), (".env.local".into(), "Local only".into())].into(),
        source: None,
    };
    let machine = machines.named("Studio").unwrap();
    app.proxy()
        .send(FromMachine { machine, said: WholeList { projects: vec![project], ..Default::default() } })
        .unwrap();
    settled(&app);
    in_settings(&app, &["Projects", "Atlas", "Environment"]);
    let (request, _) = machine_requests().pop().unwrap();
    let answer = Ok(MachinesAnswer::Environment { status: Box::new(status.clone()) });
    app.proxy().send(MachinesReply { request, answer }).unwrap();
    settled(&app);
    (app, status)
}

#[test]
fn a_masked_value_goes_only_to_the_checkout_and_sharing_plan_that_were_shown() {
    let (app, status) = editor();
    mark(&app, "Add secret");
    app.press("enter");
    app.type_text("COLOR");
    app.press("enter");
    app.press("enter");
    app.paste("cobalt-printed");
    assert!(!settled(&app).contains("cobalt-printed"));
    app.press("enter");
    let (_, MachinesRequest::Environment { machine, project, action }) = machine_requests().pop().unwrap() else {
        panic!()
    };
    let EnvironmentAction::Secret { checkout, expected, file, name, value } = *action else { panic!() };
    assert_eq!(machine.as_deref(), Some("Studio"));
    assert_eq!(project, status.here.project);
    assert_eq!(checkout, status.here);
    assert_eq!(expected, status.choices);
    assert!(file == ".env" && name == "COLOR" && value.0 == "cobalt-printed");
}

#[test]
fn keeping_a_local_copy_preserves_sharing_between_the_other_checkouts() {
    let (app, status) = editor();
    mark(&app, ".env");
    app.press("l");
    app.press("ctrl+s");
    let (_, MachinesRequest::Environment { action, .. }) = machine_requests().pop().unwrap() else { panic!() };
    let EnvironmentAction::Save { choices, .. } = *action else { panic!() };
    let mut separate = status.choices;
    separate.local.insert(".env".into());
    assert_eq!(choices, separate);
}
