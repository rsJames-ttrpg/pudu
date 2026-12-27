// Stands in for the registry package: a function with a marker on it.
module.exports = Object.assign(function resolve() {}, {
  marker: "replaced: resolve-uri comes from //replacements:resolve-uri",
});
