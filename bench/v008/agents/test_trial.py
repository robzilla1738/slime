"""Synthetic arithmetic and refusal controls, never evidence of model performance."""
import unittest

from trial import FAMILIES, audit, digest, schedule, parse


class Trial(unittest.TestCase):
    def setUp(self):
        self.plan = dict(version=1, seed=43, token_budget=500, timeout_ms=5000,
                         models=[dict(provider=p, version="test") for p in ("a", "b")],
                         tasks=[dict(id=i, family=sorted(FAMILIES)[i % len(FAMILIES)],
                                     issue=digest(("issue", i)), oracle=digest(("test", i))) for i in range(60)])
        self.plan.update({k: digest(k) for k in ("compiler", "context", "cli_tools", "structured_tools", "criteria")})
        order = schedule(self.plan)
        self.frozen = digest([self.plan, order])
        self.rows = [dict(**item, frozen=self.frozen, oracle=self.plan["tasks"][item["task"]]["oracle"],
                          evidence=digest(index), accepted=True, first_pass=True, proposed_pass=True, timeout=False,
                          tokens=30, model_ms=100, tool_ms=100, reviewer_interventions=0, cost_microusd=10000,
                          elapsed_ms=2000 if item["arm"] == "cli" else 1000) for index, item in enumerate(order)]

    def check(self):
        return audit(self.plan, self.rows, self.frozen)

    def test_pairing(self):
        self.assertEqual(len(self.rows), 1200)
        for r in self.check().values():
            self.assertEqual(r["ratio_ci95"], [2, 2])
            self.assertEqual(r["arms"]["structured"]["attempts"], 300)
            self.assertTrue(r["meets_goal"])

    def test_timeout_counts(self):
        r = next(row for row in self.rows if row["arm"] == "structured")
        r.update(timeout=True, elapsed_ms=5000, accepted=False, first_pass=False)
        result = self.check()[r["provider"]]
        self.assertFalse(result["meets_goal"])
        self.assertEqual(result["arms"]["structured"]["elapsed_ms"], 304000)
        self.assertEqual(result["arms"]["structured"]["false_accepts"], 1)

    def test_missing_or_reused(self):
        self.rows[5]["evidence"] = self.rows[7]["evidence"]
        with self.assertRaises(ValueError):
            self.check()
        self.rows.pop()
        with self.assertRaises(ValueError):
            self.check()

    def test_campaign_false_accept(self):
        # No rate or time changes for provider b. The false acceptance
        # nonetheless blocks the campaign-wide claim for both providers.
        bad = next(r for r in self.rows if r["provider"] == "a" and r["arm"] == "cli")
        bad.update(accepted=False, first_pass=False)
        results = self.check()
        self.assertEqual(results["b"]["ratio_ci95"], [2, 2])
        self.assertEqual(results["a"]["arms"]["cli"]["false_accepts"], 1)
        self.assertFalse(results["b"]["meets_goal"])
        self.assertFalse(results["a"]["meets_goal"])

    def test_ambiguous_input(self):
        for raw in ('{"accepted":false,"accepted":true}', '{"models":[{"version":"a","version":"b"}]}',
                    '{"value":NaN}', '{"value":Infinity}'):
            with self.subTest(raw=raw), self.assertRaises(ValueError):
                parse(raw)

    def test_assignment_types(self):
        for key in ("repeat", "task"):
            row = next(r for r in self.rows if r[key] == 0)
            for replacement in (False, 0.0):
                with self.subTest(key=key, replacement=replacement), self.assertRaises(ValueError):
                    row[key] = replacement
                    self.check()
            row[key] = 0

    def test_provider_identity(self):
        for provider in (" ", "A", "a ", 1):
            self.plan["models"][1]["provider"] = provider
            with self.subTest(provider=provider), self.assertRaises(ValueError):
                schedule(self.plan)

    def test_hidden_inputs(self):
        for issue in (0, 1):
            self.plan["tasks"][0]["oracle"] = self.plan["tasks"][issue]["issue"]
            with self.subTest(issue=issue), self.assertRaises(ValueError):
                schedule(self.plan)

    def test_drift(self):
        self.plan["token_budget"] += 1
        with self.assertRaises(ValueError):
            self.check()


if __name__ == "__main__":
    unittest.main()
