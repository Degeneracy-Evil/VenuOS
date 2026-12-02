"""Finite arithmetic replay of the audited equations, independent of kernel execution."""
import itertools
import json


def average(entities):
    return sum(value * weight for value, weight in entities) // sum(
        weight for _, weight in entities
    )


def signed_delta(value, origin):
    return ((value - origin + (1 << 63)) % (1 << 64)) - (1 << 63)


def snapshot(queued, current, origin):
    queue_sum = sum(signed_delta(value, origin) * weight for value, weight in queued)
    queue_weight = sum(weight for _, weight in queued)
    current_value, current_weight = current
    numerator = queue_sum + signed_delta(current_value, origin) * current_weight
    denominator = queue_weight + current_weight
    displacement = numerator // denominator
    new_origin = (origin + displacement) % (1 << 64)
    # Rebase only the retained queue, never charge the current's contribution to it.
    assert queue_sum - displacement * queue_weight == sum(
        signed_delta(value, new_origin) * weight for value, weight in queued
    )
    return new_origin


def audit():
    states = stable_debt = eligibility_checks = 0
    mutations = {}
    for positions in itertools.product((-8, 0, 5), repeat=3):
        for weights in itertools.product((15, 256, 1024, 88761), repeat=3):
            entities = list(zip(positions, weights))
            queued = entities[1:]
            for charge in (0, 1, 17):
                current = (positions[0] + charge, weights[0])
                after = [current, *queued]
                true_average = average(after)
                for origin in (0, (1 << 64) - 3):
                    virtual_time = snapshot(queued, current, origin)
                    assert signed_delta(virtual_time, 0) == true_average
                    states += 1
                    for candidate, _ in after:
                        linux = sum((value - candidate) * weight for value, weight in after) >= 0
                        assert (signed_delta(virtual_time, candidate) >= 0) == linux
                        eligibility_checks += 1
                        for name, incorrect in (
                            ("current_omitted", average(queued)),
                            ("current_counted_twice", average([current, *after])),
                            ("virtual_time_before_charge", average(entities)),
                        ):
                            if linux != (incorrect >= candidate) and name not in mutations:
                                mutations[name] = dict(
                                    before=entities, charge=charge, candidate=candidate,
                                    expected_average=true_average, mutated_average=incorrect,
                                )
    assert len(mutations) == 3
    for current_value, delayed_value in itertools.product(range(-6, 7), repeat=2):
        for current_weight, delayed_weight in itertools.product((15, 1024, 88761), repeat=2):
            delayed = (delayed_value, delayed_weight)
            saved = average([(current_value, current_weight), delayed]) - delayed_value
            if saved >= 0:
                continue
            for charge in (0, 1, 2, 19):
                actual = average([(current_value + charge, current_weight), delayed]) - delayed_value
                assert actual >= saved
                # The saved-debt floor never binds at fixed membership below the lag limit.
                assert min(0, actual) == min(0, max(actual, saved))
                stable_debt += 1

    # A third peer / membership change can make a previously small debt grow:
    # two weight-1 peers at 0 and one delayed task at 300, previously saved at V=200.
    saved, delayed = -100, 300
    before = average([(0, 1), (0, 1), (delayed, 1)])
    live = before - delayed
    assert live == -200
    new_lag = min(max(live, saved), 0)
    new_value = 0 - (new_lag * 3 // 2)
    new_mean = average([(0, 1), (0, 1), (new_value, 1)])
    assert (new_value, new_mean - new_value) == (150, -100)
    # Linux 6.12 leaves negative live lag in-place; documented 7.1 caps this debt.
    # An equal-weight pair close to parity can legitimately preempt after accounting.
    assert average([(110, 1), (110, 1)]) == 110
    assert average([(112, 1), (110, 1)]) == 111
    return dict(
        checked_queue_states=states, checked_eligibility_decisions=eligibility_checks,
        fixed_two_entity_debt_checks=stable_debt,
        incorrect_accounting_witnesses=mutations,
        documented_version_difference=dict(linux_6_12_effective_lag=live,
                                          starry_7_1_effective_lag=new_mean - new_value),
    )


if __name__ == "__main__":
    print(json.dumps(audit(), indent=2))
