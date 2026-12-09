
// Rife adapters: reuse the original signed search endpoint, without waiting for
// audio/name/season expansion. Full search supplements initial results separately.
module.exports.rifeSearch = function(page, query) {
  const keyword=searchKeyword(query);
  const key="rifeSearch:"+page+":"+keyword;
  const cached=cacheRead(key);
  if(cached!==null)return cached;
  const result=fetchSearchPage(keyword,page,Date.now()+searchPageTimeoutMs);
  cacheWrite(key,result,2*minuteMs);
  return result;
};
module.exports.rifeScore = function(id,title) {
  return searchScore(id,title);
};
