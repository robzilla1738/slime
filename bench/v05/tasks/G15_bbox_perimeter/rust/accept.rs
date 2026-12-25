#[test]
fn t() {
    let pts = [Pt { x: -1, y: 2 }, Pt { x: 4, y: -3 }, Pt { x: 2, y: 5 }, Pt { x: 0, y: 0 }];
    assert_eq!(manhattan(pts[0], pts[1]), 10);
    assert_eq!(bbox_perimeter(pts, 4), 26);
    assert_eq!(bbox_perimeter(pts, 0), 0);
}
