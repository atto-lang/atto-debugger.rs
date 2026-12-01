"""Synthetic reference: unit manifest equality does not imply site membership.

Models the declared identity algorithm in atto-index.rs src/coverage.rs.
ASCII fixtures only; not execution of the AttoIndex Rust implementation.
"""
import hashlib
import json
from itertools import combinations

def hash_json(value):
    return hashlib.sha256(json.dumps(value, sort_keys=True, separators=(",", ":"),
                                     ensure_ascii=False).encode()).hexdigest()

def require(condition, message):
    if not condition:
        raise RuntimeError(message)

def unit_manifest(unit):
    return hash_json({"config": "atto-index-facts-v1",
                      "units": [[unit[0], hash_json(unit[1:])]]})

def fact_receipt(unit, sites):
    return hash_json({"unit": unit, "sites": sorted(sites)})

def run():
    unit = ["src/a.atto", "a"*64, "fixture", "0", "b"*40,
            "atto-index-facts-v1", "accepted"]
    sites = ["f/0/site/0", "f/0/site/1", "g/0/site/0", "g/0/site/1"]
    states = [frozenset(s) for n in range(len(sites)+1) for s in combinations(sites,n)]
    manifest = unit_manifest(unit)
    comparisons = 0
    different_membership = 0
    false_positive = 0
    for left in states:
        for right in states:
            require(unit_manifest(unit) == manifest, "unit manifest drift")
            receipt_equal = fact_receipt(unit,left) == fact_receipt(unit,right)
            require(receipt_equal == (left == right), "fixture receipt mismatch")
            comparisons += 1
            if left != right:
                different_membership += 1
            for key in sites:
                if key in left and key not in right:
                    false_positive += 1
    require(comparisons == 256 and different_membership == 240 and false_positive == 256,
            "unexpected finite domain")
    print(json.dumps({"inventory_pairs": comparisons,
                      "different_inventories_same_unit_manifest": different_membership,
                      "false_positive_membership_opportunities": false_positive}))

if __name__ == "__main__":
    run()
