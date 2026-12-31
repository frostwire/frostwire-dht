# Check third-party action pins without constructing objects from YAML.
require "psych"

failed = false
Dir.glob(".github/**/*.{yml,yaml}", File::FNM_DOTMATCH).sort.each do |path|
  source = File.read(path)
  lines = source.lines
  Psych.parse_stream(source).each do |node|
    next unless node.mapping?

    node.children.each_slice(2) do |key, value|
      next unless key.scalar? && key.value == "uses"

      action = value.scalar? ? value.value : ""
      next if action.start_with?("actions/", "./")

      # Psych omits comments, so check the source after the action reference.
      suffix = lines[value.end_line].to_s[value.end_column..].to_s
      next if action.match?(/\A[^@\s]+@[0-9a-fA-F]{40}\z/) &&
              suffix.match?(/\A[\s}\]]*\s+# v\d+\.\d+\.\d+\s*\z/)

      warn "#{path}:#{key.start_line + 1}: expected a full commit and # vX.Y.Z for #{action}"
      failed = true
    end
  end
end
exit !failed
