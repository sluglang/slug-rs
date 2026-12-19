def step(remaining, numbers, names, point, total):
    while remaining != 0:
        x, y = point
        moved = (x + 1, y)
        gained = numbers[-1] + len(names[-1]) + moved[0] + moved[1]
        numbers = numbers[1:] + [numbers[0]]
        names = names[1:] + [names[0]]
        point = moved
        total += gained % 1_000
        remaining -= 1
    return total


print(step(400_000, [3, 1, 4, 1, 5, 9, 2, 6], ["ant", "bee", "cicada", "dragonfly"], (0, 7), 0))
