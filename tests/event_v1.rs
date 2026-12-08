use atto_debugger::summarize_v1;
const ROW: &str = include_str!("fixtures/event-v1.tsv");

fn row(changes: &[(usize, &str)]) -> String {
    let mut fields: Vec<_> = ROW.trim_end_matches('\n').split('\t').collect();
    for &(i, value) in changes { fields[i] = value; }
    fields.join("\t") + "\n"
}

#[test]
fn independent_boots_and_incarnations() {
    let input = ROW.to_string() + &row(&[(2,"b2"),(7,"0"),(11,"7")])
        + &row(&[(7,"2"),(9,"1"),(10,"restart")]);
    let s = summarize_v1(input.as_bytes()).unwrap();
    assert_eq!((s.events,s.streams,s.actor_incarnations,s.gap_intervals,s.builds,s.site_observations),
        (3,2,3,1,1,1));
}
#[test]
fn every_identity_dimension_matters() {
    for i in 3..=6 {
        let digest = "e".repeat(64);
        let second = row(&[(i,&digest),(7,"1")]);
        assert!(summarize_v1((ROW.to_string()+&second).as_bytes()).is_err());
        if i != 3 {
            let other_boot = row(&[(i,&digest),(2,"other")]);
            assert!(summarize_v1((ROW.to_string()+&other_boot).as_bytes()).is_err());
        }
    }
    let digest = "e".repeat(64);
    let other = row(&[(3,&digest),(2,"other")]);
    assert_eq!(summarize_v1((ROW.to_string()+&other).as_bytes()).unwrap().builds,2);
}
#[test]
fn strict_grammar_and_order() {
    for (i,value) in [(0,"v2"),(1,""),(2,"bad boot"),(3,"A"),(7,"00"),(7,"+1"),
        (7,"18446744073709551616"),(9,"-1"),(10,"unknown"),(11,"01"),(11,"payload")] {
        assert!(summarize_v1(row(&[(i,value)]).as_bytes()).is_err(), "{i}: {value}");
    }
    assert!(summarize_v1((ROW.to_string()+ROW).as_bytes()).is_err());
    assert!(summarize_v1(ROW.replace("spawn\t-","spawn\t-\tpayload").as_bytes()).is_err());
    assert!(summarize_v1(&[0xff][..]).is_err());
    assert!(summarize_v1("x".repeat(1048577).as_bytes()).is_err());
    assert!(summarize_v1(ROW.trim_end_matches('\n').as_bytes()).is_ok());
    assert!(summarize_v1(ROW.replace('\n',"\r\n").as_bytes()).is_ok());
}

#[test]
fn exact_ordinal_boundaries_and_map_local_sites() {
    let max = "18446744073709551615";
    let first = row(&[(7, "0"), (9, max), (11, max)]);
    let second = row(&[(7, max), (9, max), (11, "0")]);
    let s = summarize_v1((first.clone() + &second).as_bytes()).unwrap();
    assert_eq!((s.events, s.actor_incarnations, s.gap_intervals, s.site_observations),
        (2, 1, 1, 2));
    assert!(summarize_v1((first.clone() + &second + &second).as_bytes()).is_err());
    // Equal ordinals across different maps are two observations, not a resolved site.
    let digest = "f".repeat(64);
    let other = row(&[(2, "other"), (3, &digest), (6, &digest), (11, max)]);
    let s = summarize_v1((first + &other).as_bytes()).unwrap();
    assert_eq!((s.builds, s.streams, s.site_observations), (2, 2, 2));
}

#[test]
fn rejects_blank_and_malformed_record_boundaries() {
    for input in [
        format!("\n{ROW}"),
        format!("{ROW}\n"),
        ROW.replace('\n', "\r\r\n"),
        ROW.replace('\n', "\0\n"),
    ] {
        assert!(summarize_v1(input.as_bytes()).is_err());
    }
    let valid = ROW.trim_end_matches('\n');
    assert!(summarize_v1(valid.as_bytes()).is_ok());
}
