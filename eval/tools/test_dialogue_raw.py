import unittest

import dialogue_raw as raw


class RawEvidence(unittest.TestCase):
    def test_bounds_before_scoring(self):
        def score(query, docs):
            text = " ".join(docs)
            for forbidden in ("PDF", "XLSX", "Parquet", "cargo test"):
                self.assertNotIn(forbidden, text)
            return [0] * len(docs)

        self.assertEqual(raw.compare(raw.CASES[1], score, 1)["linked"], [6, 5])

    def test_transitive_and_historical(self):
        self.assertEqual(raw.resolve(raw.visible(raw.CASES[0]))[2], 2)
        self.assertEqual(raw.resolve(raw.visible(raw.CASES[1]))[2], 5)
        self.assertEqual(raw.resolve(raw.visible(raw.CASES[2]))[2], 12)

    def test_conflict_requires_review(self):
        for target in (1, 3):
            with self.assertRaises(ValueError):
                raw.resolve([raw.Event(1, "A", "a"), raw.Event(2, "A", "b", 1),
                             raw.Event(3, "A", "c", target)])

    def test_missing_link_does_not_infer_replacement_from_labels(self):
        case = raw.CASES[12]
        result = raw.compare(case, raw.bm25, 1)
        self.assertEqual(result["raw"], result["linked"])
        self.assertIn(16, result["linked"])
        self.assertNotIn(18, result["linked"])

    def test_same_project_and_evidence_budget(self):
        for case in raw.CASES:
            ids = {e.seq for e in raw.visible(case)}
            self.assertTrue(ids.issuperset(case.need + case.obsolete))
            for variant in raw.compare(case, raw.bm25, 2).values():
                self.assertTrue(ids.issuperset(variant))
                self.assertLessEqual(len(variant), 4)


if __name__ == "__main__":
    unittest.main()
