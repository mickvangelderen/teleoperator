"""Bundle the native C ABI when building a wheel from this repository."""
import json
from pathlib import Path
import shutil
import subprocess

from setuptools import Distribution, setup
from setuptools.command.build_py import build_py
from wheel.bdist_wheel import bdist_wheel


class BuildBindings(build_py):
    def run(self):
        super().run()
        manifest = Path(__file__).resolve().parents[1] / "Cargo.toml"
        records = subprocess.run(
            ["cargo", "build", "--manifest-path", str(manifest), "--release",
             "--no-default-features", "--features", "c", "--message-format=json-render-diagnostics"],
            check=True, stdout=subprocess.PIPE, text=True,
        )
        library = next(
            Path(filename)
            for line in records.stdout.splitlines()
            for record in [json.loads(line)]
            if record.get("reason") == "compiler-artifact"
            and record["target"]["name"] == "teleoperator_bindings"
            for filename in record["filenames"]
            if filename.endswith((".so", ".dylib", ".dll"))
        )
        shutil.copy2(library, Path(self.build_lib) / "teleoperator" / library.name)


class NativeDistribution(Distribution):
    def has_ext_modules(self):
        return True


class PlatformWheel(bdist_wheel):
    def get_tag(self):
        return ("py3", "none", super().get_tag()[2])


setup(distclass=NativeDistribution, cmdclass={"build_py": BuildBindings, "bdist_wheel": PlatformWheel})
