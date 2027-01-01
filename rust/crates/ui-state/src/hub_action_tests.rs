use super::{ContainerAction, GuestAction, HubAction, PowerAction, Target};

/// Risk: a stray click restarts a machine, stops a container or revokes a key.
#[test]
fn everything_that_interrupts_a_person_asks_first_and_names_the_target() {
    let nas = || Target::new("n1", "nas01");
    let container = |action| HubAction::Container {
        target: nas(),
        connector_id: "docker01".to_owned(),
        action,
    };
    for action in [
        HubAction::Power(nas(), PowerAction::Restart),
        HubAction::Power(nas(), PowerAction::ShutDown),
        container(ContainerAction::Stop),
        container(ContainerAction::Restart),
        HubAction::RunAction(nas()),
        HubAction::RevokeApiKey(nas()),
        HubAction::RevokeEnrollmentToken(nas()),
        HubAction::RevokeDeviceAccess(nas()),
        HubAction::RemoveDevice(nas()),
        HubAction::RemoveDockerHost(nas()),
        HubAction::RemoveConnection(nas()),
        HubAction::Guest(nas(), GuestAction::Start),
        HubAction::Guest(nas(), GuestAction::Stop),
        HubAction::DeleteGroup(nas()),
        HubAction::SetUserEnabled(nas(), false),
    ] {
        let asked = action.confirmation().expect("asks first");
        assert!(asked.title.contains("nas01"), "{}", asked.title);
    }
    let restart = HubAction::Power(nas(), PowerAction::Restart);
    assert_eq!(restart.confirmation().unwrap().title, "Restart nas01?");
    assert_eq!(restart.failed_message(), "Could not restart nas01.");
}
