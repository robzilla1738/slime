//! A failure that requires distant sections must keep both, in source order.
use slime_fuzz::{
    generate::generate_positive,
    model::{Oracle, SectionKind},
    shrink::shrink_sections,
};

#[test]
fn shrink_across_seed_extremes_keeps_both_endpoints_and_rebuilds_answers() {
    for seed in [0, u64::MAX] {
        let p = generate_positive(seed, 7).expect("generate positive program");
        assert_eq!(
            p.source,
            generate_positive(seed, 7)
                .expect("generate positive program")
                .source
        );
        let values: Vec<_> = p
            .sections
            .iter()
            .filter_map(|s| match &s.kind {
                SectionKind::Value { value, .. } => Some((&s.name, *value)),
                _ => None,
            })
            .collect();
        let (first, a) = values[0];
        let (last, b) = *values.last().expect("last positive section");
        assert_ne!(first, last);
        let shrunk = shrink_sections(&p, |c| {
            [first, last]
                .iter()
                .all(|name| c.sections.iter().any(|s| &s.name == *name))
        });
        assert_eq!(shrunk.removed + 2, p.sections.len());
        assert_eq!(shrunk.program.sections[0].name, *first);
        assert_eq!(shrunk.program.sections[1].name, *last);
        let Oracle::Output { stdout, probe } = shrunk.program.oracle else {
            panic!("mode changed")
        };
        assert_eq!(stdout, format!("{first}={a}\n{last}={b}\n"));
        // Evaluate the two-term polynomial directly in unsigned arithmetic.
        let x = 0x5851_f42d_4c95_7f2d_u64;
        let w = 0x9e37_79b9_7f4a_7c15_u64;
        let expected = 0x2545_f491_4f6c_dd1d_u64
            .wrapping_mul(x.wrapping_mul(x))
            .wrapping_add(w.wrapping_mul((a as u64).wrapping_mul(x).wrapping_add(b as u64)));
        assert_eq!(probe as u64, expected);
    }
}
