class Slime < Formula
  desc "Zero-GC, lifetime-free systems programming language with deterministic replay"
  homepage "https://github.com/robzilla1738/slime"
  version "0.0.10"
  license any_of: ["MIT", "Apache-2.0"]

  on_macos do
    on_arm do
      url "https://github.com/robzilla1738/slime/releases/download/v#{version}/slime-#{version}-macos-arm64.tar.gz"
      sha256 "0000000000000000000000000000000000000000000000000000000000000000"
    end
    on_intel do
      url "https://github.com/robzilla1738/slime/releases/download/v#{version}/slime-#{version}-macos-x86_64.tar.gz"
      sha256 "0000000000000000000000000000000000000000000000000000000000000000"
    end
  end

  on_linux do
    on_arm do
      url "https://github.com/robzilla1738/slime/releases/download/v#{version}/slime-#{version}-linux-arm64.tar.gz"
      sha256 "0000000000000000000000000000000000000000000000000000000000000000"
    end
    on_intel do
      url "https://github.com/robzilla1738/slime/releases/download/v#{version}/slime-#{version}-linux-x86_64.tar.gz"
      sha256 "0000000000000000000000000000000000000000000000000000000000000000"
    end
  end

  def install
    bin.install "bin/slime"
    pkgshare.install Dir["share/slime/*"]
  end

  test do
    assert_equal "slime #{version}", shell_output("#{bin}/slime --version").strip
  end
end
