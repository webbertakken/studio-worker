import os
import sys
import tempfile
import types
import unittest
from unittest import mock

from pipelines import common, counting


class Hub:
    """Hugging Face's hub, whose first download breaks off after so many files."""

    def __init__(self, folder, files, breaks_after):
        self.folder, self.files, self.breaks_after, self.downloads = folder, files, breaks_after, 0

    def snapshot_download(self, _repo, revision, allow_patterns=None, local_files_only=False):
        if local_files_only:
            if not os.listdir(self.folder):
                raise FileNotFoundError("nothing is cached")
            # The hub answers with the folder of a snapshot however much of it is there.
            return self.folder
        self.downloads += 1
        files = self.files[: self.breaks_after] if self.downloads == 1 else self.files
        for name in files:
            os.makedirs(os.path.dirname(os.path.join(self.folder, name)), exist_ok=True)
            open(os.path.join(self.folder, name), "w").close()
        if len(files) < len(self.files):
            raise ConnectionError("the connection broke")
        return self.folder


class Snapshot(unittest.TestCase):
    def test_a_download_that_broke_off_after_any_file_is_finished_the_next_time(self):
        for name in ("CLAP_FILES", "AESTHETICS_FILES"):
            files = getattr(counting, name)
            for breaks_after in range(len(files)):
                with self.subTest(name, breaks_after=breaks_after), tempfile.TemporaryDirectory() as folder:
                    hub = Hub(folder, files, breaks_after)
                    fake = types.SimpleNamespace(snapshot_download=hub.snapshot_download)
                    with mock.patch.dict(sys.modules, {"huggingface_hub": fake}):
                        with self.assertRaises(ConnectionError):
                            common.snapshot("a/model", "r" * 40, list(files), needs=files)
                        common.snapshot("a/model", "r" * 40, list(files), needs=files)
                        common.snapshot("a/model", "r" * 40, list(files), needs=files)
                    self.assertEqual(hub.downloads, 2)

    def test_every_file_a_judge_downloads_is_one_it_asks_to_be_whole(self):
        with mock.patch.object(common, "snapshot") as snapshot:
            counting.prepare()
        for call in snapshot.call_args_list:
            self.assertEqual(call.args[2], list(call.kwargs["needs"]))


if __name__ == "__main__":
    unittest.main()
