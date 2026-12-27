// Default ESLint ruleset the bot falls back to for repos that don't have their own
// eslint.config.js. Deliberately small and dependency-free so it works offline in the
// container without needing extra plugins installed.
module.exports = [
  {
    rules: {
      "no-unused-vars": "warn",
      "no-var": "warn",
      eqeqeq: "warn",
      "no-console": "off",
    },
  },
];
