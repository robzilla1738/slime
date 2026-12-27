"""Synthetic client observations only. No sockets, timers, or workload run."""

import unittest

from w5_tuples import analyze
from w5_loopback_report import compare


def connection(phase, cycle, key, port, start):
    return {
        "phase": phase,
        "cycle": cycle,
        "id": key,
        "localPort": port,
        "startedMs": start,
        "connectedMs": start + 1,
    }


class PriorPorts(unittest.TestCase):
    def setUp(self):
        partials = [connection("partial", 5 + 5 * (i // 8), None, 30000 + i, i * 2) for i in range(16)]
        health = [connection("health", 5, None, 30100, 15), connection("health", 10, None, 30101, 32)]
        ports = [[str(i + 161), 30015 + i] for i in range(80)]
        burst = [connection("burst", 10, key, port, 34) for key, port in ports]
        self.trace = {
            "cycles": 10,
            "endpoint": 50001,
            "connections": [*partials, *health, *burst],
            "ports": ports,
            "accepts": [f"accept slot {port}" for key, port in ports if key != "161"],
            "bursts": [{"firstId": 161, "fresh": 80, "lastConnectMs": 600}],
            "failures": [
                {
                    "key": "burst/ECONNRESET/fresh",
                    "id": "161",
                    "localPort": 30015,
                    "connectMs": 600,
                    "bytesRead": 0,
                }
            ],
        }

    def test_independent_listener(self):
        self.trace.update(timeOriginMs=1000, endMs=750, wallEndMs=1750)
        self.trace["connections"][-80]["connectedMs"] = 634
        samples = [dict(startMs=start, connectMs=duration, port=51000)
                   for start, duration in [(980, 1), (1030, 1), (1060, 15), (1751, 1)]]
        wave, = compare(self.trace, samples)["waves"]["reset"]
        self.assertEqual(wave["nearbyMs"], 1)
        self.assertEqual(wave["overlappingSlow"], 1)
        self.assertEqual(wave["resets"], 1)
        wave, = compare(self.trace, samples[::3])["waves"]["reset"]
        self.assertIsNone(wave["nearbyMs"])
        self.assertEqual(wave["overlapping"], 0)
        with self.assertRaises(AssertionError):
            compare(self.trace, samples[:-1])
        with self.assertRaises(AssertionError):
            compare(dict(self.trace, wallEndMs=1780), samples)
        with self.assertRaises(AssertionError):
            compare(dict(self.trace, endpoint=51000), samples)

    def test_prior_partial(self):
        result = analyze(self.trace)
        self.assertEqual(result["prior_client_connections"]["reset"], {"connections": 1, "prior_partial": 1})
        self.assertEqual(result["prior_client_connections"]["other"]["no_prior_observation"], 79)
        self.assertEqual(result["outcomes"]["failed_absent"], 1)

    def test_overlap_and_later(self):
        self.trace["connections"][15].update(startedMs=33, connectedMs=36)
        result = analyze(self.trace)["prior_client_connections"]["reset"]
        self.assertEqual(result, {"connections": 1, "no_prior_observation": 1, "overlap": 1})
        self.trace["connections"][15].update(startedMs=37, connectedMs=38)
        result = analyze(self.trace)["prior_client_connections"]["reset"]
        self.assertEqual(result, {"connections": 1, "no_prior_observation": 1})

    def test_incomplete_evidence(self):
        self.trace["connections"].pop(0)
        with self.assertRaises(AssertionError):
            analyze(self.trace)
        self.trace.pop("connections")
        self.assertIsNone(analyze(self.trace)["prior_client_connections"])

    def test_wrong_port(self):
        self.trace["connections"][-1]["localPort"] += 1
        with self.assertRaises(AssertionError):
            analyze(self.trace)


if __name__ == "__main__":
    unittest.main()
