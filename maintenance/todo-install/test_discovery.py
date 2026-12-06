"""Release ordering and explicit stream boundaries, independent of publication order."""
import unittest
from unittest.mock import patch

import discovery


def release(identity, version, draft=False, prerelease=None):
    return {"id": identity, "tag_name": "rust-v" + version, "draft": draft,
            "prerelease": "-" in version if prerelease is None else prerelease}


class ReleaseDiscovery(unittest.TestCase):
    def test_semantic_order_and_invalid_numeric_identifiers(self):
        key = discovery.version_key
        self.assertGreater(key("0.175.0-alpha.10"), key("0.175.0-alpha.9"))
        self.assertGreater(key("0.175.0"), key("0.175.0-alpha.999"))
        self.assertGreater(key("0.176.0-alpha.1"), key("0.175.0"))
        for invalid in ("0.01.0", "0.175.0-alpha.01", "0.175", "../version"):
            self.assertIsNone(key(invalid))

    def test_alpha_search_covers_later_pages_and_ignores_stable_and_draft_releases(self):
        first = [release(index, f"0.174.0-alpha.{index}") for index in range(97)]
        first += [release(97, "0.175.0-alpha.9"), release(98, "0.176.0"), release(99, "99.0.0-alpha.1", True)]
        second = [release(100, "0.175.0-alpha.10")]
        with patch.object(discovery, "credential", return_value="synthetic"), \
             patch.object(discovery, "api", side_effect=[first, second]) as api, \
             patch.object(discovery, "upstream_commit", return_value="b" * 40) as resolve:
            result = discovery.discover("alpha")
        self.assertEqual(api.call_count, 2)
        self.assertEqual(result["upstream_version"], "0.175.0-alpha.10")
        resolve.assert_called_once_with("0.175.0-alpha.10")
        self.assertEqual(result["channel"], "alpha")
        self.assertEqual(result["upstream_commit"], "b" * 40)

    def test_stable_requires_official_stable_metadata_and_unknown_stream_cannot_query(self):
        releases = [release(1, "0.175.0-alpha.99"), release(2, "0.174.1"), release(3, "0.174.0"),
                    release(4, "9.0.0", prerelease=True), release(5, "8.0.0", prerelease="false"),
                    {"id": 6, "tag_name": "rust-v7.0.0", "draft": False}]
        with patch.object(discovery, "credential", return_value="synthetic") as credentials, \
             patch.object(discovery, "api", return_value=releases), \
             patch.object(discovery, "upstream_commit", return_value="b" * 40):
            with self.assertRaisesRegex(ValueError, "explicit"):
                discovery.discover("automatic")
            credentials.assert_not_called()
            self.assertEqual(discovery.discover("stable")["upstream_version"], "0.174.1")

    def test_repeated_or_unavailable_pages_and_absent_channel_fail_explicitly(self):
        with patch.object(discovery, "credential", return_value="synthetic"):
            for batch, error in (({}, "unavailable"), ([], "no published"),
                                 ([release(i, "0.174.0-alpha.1") for i in range(100)], "repeated")):
                with patch.object(discovery, "api", return_value=batch), self.assertRaisesRegex(ValueError, error):
                    discovery.discover("alpha")


if __name__ == "__main__":
    unittest.main()
