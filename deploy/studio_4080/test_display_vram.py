import sys
import unittest
from types import SimpleNamespace
from unittest.mock import Mock, patch

import display_vram as policy
import install


class DisplayBudgetTests(unittest.TestCase):
    def test_ceiling_and_reserve(self):
        self.assertEqual(policy.budget_mib(16375, 15000, 0), 8695)
        self.assertEqual(policy.budget_mib(24576, 20000, 0), 10240)
        self.assertEqual(policy.budget_mib(16375, 6000, 0), 2416)
        self.assertEqual(policy.budget_mib(16375, 3000, 0), 0)
        self.assertEqual(policy.budget_mib(16375, 5000, 1000), 2416)

    def test_native_workers(self):
        for mask, allowed in [(None, True), ("0", True), ("1", False), ("", False),
                              ("GPU-" + policy.DISPLAY, False), ("GPU-" + policy.COMPUTE, True)]:
            env = {"CUDA_DEVICE_ORDER": "PCI_BUS_ID"}
            if mask is not None:
                env["CUDA_VISIBLE_DEVICES"] = mask
            policy.native_env(env)
            self.assertEqual(env["CUDA_VISIBLE_DEVICES"], "GPU-" + policy.COMPUTE if allowed else "")

    def test_reordered_cards_and_external_use(self):
        cuda = Mock()
        cuda.device_count.return_value = 2
        cards = [SimpleNamespace(name="RTX 4080", uuid=policy.DISPLAY),
                 SimpleNamespace(name="RTX 3090", uuid=policy.COMPUTE)]
        cuda.get_device_properties.side_effect = cards.__getitem__
        cuda.mem_get_info.return_value = (15000 << 20, 16375 << 20)
        cuda.memory_reserved.return_value = 1000 << 20
        cuda.get_per_process_memory_fraction.side_effect = (
            lambda index: cuda.set_per_process_memory_fraction.call_args.args[0]
        )
        with (
            patch.dict(sys.modules, {"torch": SimpleNamespace(cuda=cuda), "loggers": Mock()}),
            patch.dict(policy._limits, {}, clear=True),
            patch.object(policy, "_claim_display"),
            patch.object(policy, "_free_mib", return_value=6000) as driver,
        ):
            policy.enforce("image")
            cuda.set_per_process_memory_fraction.assert_called_once_with(3416 / 16375, 0)
            self.assertEqual(policy.room_mib(0, 15000, 16375), 2416)
            self.assertEqual(policy.room_mib(1, 20000, 24575), 20000)
            driver.return_value = 3000
            with self.assertRaises(RuntimeError):
                policy.enforce("video")
            driver.side_effect = OSError
            with self.assertRaises(OSError):
                policy.enforce("video")

    def test_installer_is_idempotent(self):
        for name, patches in install.PATCHES.items():
            for newline in ("\n", "\r\n"):
                data = newline.join(old for old, _ in patches).encode()
                result = install.render(name, data)
                self.assertEqual(install.render(name, result), result)
                with self.assertRaises(ValueError):
                    install.render(name, b"changed upstream")


if __name__ == "__main__":
    unittest.main()
