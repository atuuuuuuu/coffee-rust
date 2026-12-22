use coffee::model::Project;
/// Written by the JavaScript version's own code.
#[test]
fn opens_a_project_from_coffee_0_2() {
    let p = Project::from_json(include_str!("data/coffee-0.2.brew")).unwrap();
    assert_eq!((p.clips.len(), p.markers.len(), p.tracks.len()), (4, 1, 5));
    let b = p.clips.iter().find(|c| c.tr.is_some()).unwrap();
    assert_eq!((b.src, b.val("temp", 0.0), b.key.as_deref()), (2.5, 30.0, Some("#00ff00")));
    assert_eq!(p.clips[0].val("scale", 2.0), 140.0);
    assert!(p.clips.iter().any(|c| c.text.as_ref().is_some_and(|t| t.boxed)));
    assert!(p.to_json().contains("\"luts\"") && p.to_json().contains("\"range\""), "parts this version ignores must survive saving");
}
