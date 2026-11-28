use super::*;

#[test]
fn execution_configuration_preserves_input_order_and_width() {
    let (seed, config) = fixture();
    let capture = |entries: Vec<([u8; 20], Account)>| {
        NativeConfigurationInput::capture(
            seed.input.block_gas_limit,
            seed.input.genesis_timestamp,
            seed.input.genesis_root,
            seed.input.enforce,
            seed.input.ficus,
            &entries.into_iter().collect(),
            &seed.input.validators,
            &seed.input.dpos,
            seed.input.original_sum,
        )
        .finish(&seed.rewards)
    };
    let distinct = vec![([1; 20], account(&[2])), ([3; 20], account(&[]))];
    let mut reversed = distinct.clone();
    reversed.reverse();
    assert_eq!(
        root(&capture(distinct), &config),
        root(&capture(reversed), &config)
    );
    for value in [0u8, 2] {
        let minimal = if value == 0 { vec![] } else { vec![value] };
        let mut fixed = vec![0; 32];
        fixed[31] = value;
        let minimal_account = account(&minimal);
        let fixed_account = account(&fixed);
        let left = capture(vec![([1; 20], minimal_account.clone())]);
        let right = capture(vec![([1; 20], fixed_account.clone())]);
        assert_eq!(left.input.accounts.len(), 1);
        assert_eq!(right.input.accounts.len(), 1);
        assert_ne!(
            root(&left, &config).unwrap(),
            root(&right, &config).unwrap()
        );
        let duplicate = capture(vec![
            ([1; 20], fixed_account.clone()),
            ([1; 20], minimal_account.clone()),
        ]);
        let reverse = capture(vec![([1; 20], minimal_account), ([1; 20], fixed_account)]);
        assert_eq!(root(&duplicate, &config), root(&left, &config));
        assert_eq!(root(&reverse, &config), root(&right, &config));
    }
    let values = capture(vec![([1; 20], account(&[1])), ([1; 20], account(&[2]))]);
    let reversed = capture(vec![([1; 20], account(&[2])), ([1; 20], account(&[1]))]);
    assert_ne!(root(&values, &config), root(&reversed, &config));
    let original = root(&seed, &config).unwrap();
    let mut variants = Vec::new();
    let mut changed = seed.clone();
    changed.input.validators.reverse();
    variants.push(changed);
    let mut changed = seed.clone();
    changed.input.validators[0].delegations.reverse();
    variants.push(changed);
    let mut changed = seed.clone();
    changed.rewards.redelegations.reverse();
    variants.push(changed);
    let mut changed = seed.clone();
    changed.rewards.rewards_distribution_frequency.reverse();
    variants.push(changed);
    let mut changed = seed.clone();
    changed
        .input
        .validators
        .push(changed.input.validators[0].clone());
    variants.push(changed);
    let mut changed = seed.clone();
    changed.input.validators[0]
        .delegations
        .push(([7; 20], vec![8]));
    variants.push(changed);
    for value in [0u8, 6] {
        let minimal = if value == 0 { vec![] } else { vec![value] };
        let mut fixed = vec![0; 32];
        fixed[31] = value;
        for delegation in [false, true] {
            let mut left = seed.clone();
            let mut right = seed.clone();
            if delegation {
                left.input.validators[0].delegations[0].1 = minimal.clone();
                right.input.validators[0].delegations[0].1 = fixed.clone();
            } else {
                left.input.validators[0].total_stake = minimal.clone();
                right.input.validators[0].total_stake = fixed.clone();
            }
            assert_ne!(root(&left, &config), root(&right, &config));
        }
    }
    for changed in variants {
        let actual = root(&changed, &config).unwrap();
        assert_ne!(actual.canonical_bytes(), original.canonical_bytes());
        assert_ne!(actual.digest(), original.digest());
    }
}
