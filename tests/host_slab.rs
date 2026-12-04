use runa::host::{HostSlab, HostSlabError};

#[test]
fn public_host_handles_are_generation_checked() {
    let mut slab = HostSlab::with_limit(1024);
    let old = slab.alloc(String::from("old")).unwrap();
    slab.release(old).unwrap();
    let new = slab.alloc(String::from("new")).unwrap();

    assert_ne!(old, new);
    assert!(matches!(slab.get(old), Err(HostSlabError::StaleHandle)));
    assert_eq!(slab.get(new).unwrap(), "new");
}

#[test]
fn public_host_quota_failure_preserves_existing_values() {
    let mut slab = HostSlab::with_limit(1);
    assert!(matches!(
        slab.alloc(String::from("too large")),
        Err(HostSlabError::QuotaExceeded)
    ));
    assert_eq!(slab.used_bytes(), 0);
}
