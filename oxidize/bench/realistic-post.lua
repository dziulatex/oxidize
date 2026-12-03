-- wrk script for bench/realistic.sh: POST to a path template, "{c}" replaced
-- by one of 1000 customer names per request.
-- Usage: wrk -s realistic-post.lua URL -- /php/orders/{c}/book/1299
local template
function init(args)
  template = args[1]
  math.randomseed(os.time() + math.floor(os.clock() * 1e6))
end
function request()
  local path = template:gsub("{c}", "c" .. math.random(1, 1000))
  return wrk.format("POST", path)
end
