use super::*;
#[test]
fn asynchronous_headset_events_do_not_steal_a_response() -> Result<()> {
    let (local, remote) = UnixDatagram::pair()?;
    remote.send(&[2, 2, 1, 57])?;
    assert_eq!(next(&local, Family::Kitty, false)?, None);
    remote.send(&[2, 2, 1, 56])?;
    remote.send(&[3, 1, 2, 5, 0x62])?;
    assert_eq!(
        next(&local, Family::Kitty, true)?.unwrap(),
        [3, 1, 2, 5, 0x62]
    );
    remote.send(&[1; 513])?;
    assert!(next(&local, Family::Pod, true).is_err());
    Ok(())
}

fn obj(objects: &mut ManagedObjects, path: &str, kind: &str, attrs: Props) {
    objects
        .entry(Path::try_from(path).unwrap())
        .or_default()
        .insert(
            zbus::names::OwnedInterfaceName::try_from(kind).unwrap(),
            attrs,
        );
}
fn service(objects: &mut ManagedObjects, path: &str, device: &str) {
    obj(
        objects,
        path,
        SERVICE,
        HashMap::from([
            (
                "Device".to_string(),
                OwnedValue::try_from(Variant::from(Path::try_from(device).unwrap())).unwrap(),
            ),
            (
                "UUID".to_string(),
                OwnedValue::try_from(Variant::from(uuid(Family::Pod.ids()[0]))).unwrap(),
            ),
        ]),
    );
}
#[test]
fn require_the_correct_parent_and_an_unambiguous_service() {
    let mut o = ManagedObjects::new();
    for (dev, paired) in [("/paired", true), ("/nearby", false)] {
        obj(
            &mut o,
            dev,
            DEVICE,
            HashMap::from([
                ("Paired".to_string(), paired.into()),
                ("Connected".to_string(), true.into()),
                ("ServicesResolved".to_string(), true.into()),
            ]),
        );
    }
    service(&mut o, "/nearby/a", "/nearby");
    let mut tree = Tree(o);
    assert!(tree.routes(None).is_empty());
    service(&mut tree.0, "/paired/b", "/paired");
    let path = Path::try_from("/paired").unwrap();
    assert_eq!(tree.routes(None), vec![(Family::Pod, path.clone())]);
    assert!(tree.routes(Some(Family::Kitty)).is_empty());
    let svc = Family::Pod.ids()[0];
    assert!(tree.child(&path, SERVICE, svc).is_ok());
    service(&mut tree.0, "/paired/c", "/paired");
    assert!(tree.child(&path, SERVICE, svc).is_err());
}
