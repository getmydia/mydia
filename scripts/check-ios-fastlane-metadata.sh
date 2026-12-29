#!/usr/bin/env bash
#
# Assert the iOS fastlane metadata helpers behave, using the system ruby.
#
# A Fastfile only loads under fastlane, so these two functions live in their own
# plain-Ruby file to be testable here. `Repo checks` separately proves the
# Fastfile still parses and that the file is reachable via require_relative;
# this proves the logic inside it.
#
# It also reads the Fastfile as text to pin one setting whose failure is
# silent: notify_external_testers must stay enabled for external distribution.
# The comment on it there says why.
set -euo pipefail
export LC_ALL=C.UTF-8

cd "$(dirname "$0")/.."

ruby - "player/ios/fastlane/release_metadata.rb" <<'RUBY'
require File.expand_path(ARGV[0])
require "tempfile"

failures = []
check = lambda do |desc, got, want|
  failures << "#{desc}: got #{got.inspect}, wanted #{want.inspect}" unless got == want
end

# Group names are matched exactly by App Store Connect, so the hyphen and the
# capital P in "Pre-release" are load-bearing.
ENV.delete("TESTFLIGHT_GROUPS")
check.call("unset falls back to the pre-split group", testflight_groups, ["Beta"])

ENV["TESTFLIGHT_GROUPS"] = ""
check.call("empty falls back", testflight_groups, ["Beta"])

ENV["TESTFLIGHT_GROUPS"] = "Pre-release"
check.call("a prerelease reaches one group", testflight_groups, ["Pre-release"])

ENV["TESTFLIGHT_GROUPS"] = "Beta,Pre-release"
check.call("a stable release reaches both", testflight_groups, ["Beta", "Pre-release"])

ENV["TESTFLIGHT_GROUPS"] = " Beta , Pre-release "
check.call("whitespace is trimmed", testflight_groups, ["Beta", "Pre-release"])

ENV["TESTFLIGHT_GROUPS"] = "Beta,,Pre-release"
check.call("empty entries are dropped", testflight_groups, ["Beta", "Pre-release"])

# Apple refuses an empty "What to Test" for external distribution, so every
# failure mode here has to land on the literal rather than on "".
ENV.delete("TESTFLIGHT_CHANGELOG_PATH")
check.call("no notes path", testflight_changelog, "Automated beta build.")

ENV["TESTFLIGHT_CHANGELOG_PATH"] = ""
check.call("empty notes path", testflight_changelog, "Automated beta build.")

ENV["TESTFLIGHT_CHANGELOG_PATH"] = "/nonexistent/notes.txt"
check.call("unreadable notes path", testflight_changelog, "Automated beta build.")

blank = Tempfile.new("notes")
blank.write("   \n\n")
blank.flush
ENV["TESTFLIGHT_CHANGELOG_PATH"] = blank.path
check.call("blank notes file", testflight_changelog, "Automated beta build.")

real = Tempfile.new("notes")
real.write("\nWhat changed.\n\n")
real.flush
ENV["TESTFLIGHT_CHANGELOG_PATH"] = real.path
check.call("real notes are read and stripped", testflight_changelog, "What changed.")

# External distribution flag defaults to true (releases / refresh cron) and is
# false only when internal-only builds are requested (on-demand).
ENV.delete("TESTFLIGHT_DISTRIBUTE_EXTERNAL")
check.call("unset distribute_external defaults to true", testflight_distribute_external?, true)

ENV["TESTFLIGHT_DISTRIBUTE_EXTERNAL"] = "true"
check.call("distribute_external true string resolves to true", testflight_distribute_external?, true)

ENV["TESTFLIGHT_DISTRIBUTE_EXTERNAL"] = "false"
check.call("distribute_external false string resolves to false", testflight_distribute_external?, false)

# A branch build is numbered just above this, so it must compare integers one
# by one, not as strings or floats (17000042.10 > 17000042.9).
check.call("empty list", max_build_number([]), nil)
check.call("integers", max_build_number(%w[17000041 17000042 9000000]), "17000042")
check.call("dotted beats its integer", max_build_number(%w[17000042 17000042.1]), "17000042.1")
check.call("suffix compares as an integer",
           max_build_number(%w[17000042.9 17000042.10]), "17000042.10")
check.call("next integer beats any suffix",
           max_build_number(%w[17000042.10 17000043]), "17000043")
check.call("leading zeros are normalised", max_build_number(%w[017000042]), "17000042")
raised = begin
  max_build_number(%w[17000042 1.0-beta])
  false
rescue ArgumentError
  true
end
check.call("an unreadable number raises", raised, true)

# The Fastfile only loads under fastlane, so this reads it as text, skipping
# comments. notify_external_testers is what releases an approved build to
# external testers. While it was false every build waited at "Approved", and the
# public links closed once the last released build expired (#746). It must stay
# wired to distribute_ext (defaulting to true for external distribution) in the
# upload lane, and on in the lane that distributes a release once published.
fastfile = File.read(File.join(File.dirname(File.expand_path(ARGV[0])), "Fastfile"))
code = fastfile.lines.reject { |l| l.lstrip.start_with?("#") }.join
check.call("the Fastfile sets distribute_external",
           code.scan(/distribute_external:\s*(\w+)/).flatten, ["distribute_ext", "true"])
check.call("the Fastfile notifies external testers",
           code.scan(/notify_external_testers:\s*(\w+)/).flatten, ["distribute_ext", "true"])
check.call("no lane skips the processing wait",
           code.include?("skip_waiting_for_build_processing"), false)

if failures.empty?
  puts "ios fastlane metadata: all cases pass"
else
  failures.each { |f| warn "FAIL: #{f}" }
  exit 1
end
RUBY
