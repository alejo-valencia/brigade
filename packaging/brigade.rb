# The file for Homebrew. The release workflow fills in the version and the checksums.
class Brigade < Formula
  desc "Runs a team of GitHub Copilot agents side by side in your terminal"
  homepage "https://github.com/alejo-valencia/brigade"
  version "@VERSION@"
  license any_of: ["MIT", "Apache-2.0"]

  depends_on "tmux"

  on_macos do
    on_arm do
      url "https://github.com/alejo-valencia/brigade/releases/download/v@VERSION@/brigade-macos-arm64.tar.gz"
      sha256 "@macos-arm64@"
    end
    on_intel do
      url "https://github.com/alejo-valencia/brigade/releases/download/v@VERSION@/brigade-macos-x86_64.tar.gz"
      sha256 "@macos-x86_64@"
    end
  end

  on_linux do
    on_arm do
      url "https://github.com/alejo-valencia/brigade/releases/download/v@VERSION@/brigade-linux-arm64.tar.gz"
      sha256 "@linux-arm64@"
    end
    on_intel do
      url "https://github.com/alejo-valencia/brigade/releases/download/v@VERSION@/brigade-linux-x86_64.tar.gz"
      sha256 "@linux-x86_64@"
    end
  end

  def install
    bin.install "brigade"
  end

  def caveats
    <<~EOS
      Brigade needs the GitHub Copilot CLI. Sign in one time with `copilot login`.
      Then run `brigade` in the folder of your project.
    EOS
  end

  test do
    assert_match version.to_s, shell_output("#{bin}/brigade --version")
    system bin/"brigade", "init"
    assert_path_exists testpath/".brigade/TEAM.md"
  end
end
